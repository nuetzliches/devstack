//! A lane whose need names GPUs (a profile's `need`, `[lanes.need]`,
//! `--gpus`; ADR-0114) goes only to a node with such a GPU: the placement
//! says why a node without one cannot take it, and a lease, the pool's
//! choice or one named onto that node, never lands there (#728).

use devstack_node::coordinator::{self, LeaseRequest, Report};
use devstack_node::member::Local;
use devstack_node::share::{Gpu, GpuNeed, Need};
use devstack_node::store::{SHELL, Store};
use std::path::Path;

const GIB: u64 = 1 << 30;

fn start(dir: &Path) -> (String, String) {
    let fp = coordinator::init(dir, &["127.0.0.1".into()]).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
        .unwrap();
    let url = format!(
        "https://127.0.0.1:{}",
        listener.local_addr().unwrap().port()
    );
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        rt.block_on(coordinator::serve(&dir, listener, std::future::pending()))
            .unwrap();
    });
    (url, fp)
}

/// The profile of #728: `need = { cpus = 6, disk = "60G", gpus = { count =
/// 1, memory = "14G" } }`, as the daemon sends it as the lease's floor.
fn face() -> Need {
    Need {
        cpus: 6.0,
        disk_lane: 60 * GIB,
        gpus: Some(GpuNeed {
            count: 1,
            memory: 14 * GIB,
        }),
        ..Need::default()
    }
}

fn ask(node: &str) -> LeaseRequest {
    LeaseRequest {
        node: node.into(),
        repo: "shop".into(),
        lane: "train".into(),
        need: Need {
            cpus: 1.0,
            memory: GIB,
            ..Need::default()
        },
        need_from: None,
        floor: Some(face()),
        profile: Some("face".into()),
        devstack: None,
        warm: false,
    }
}

#[test]
fn a_lane_that_needs_a_gpu_goes_only_to_a_node_with_one() {
    let coord = tempfile::tempdir().unwrap();
    let (url, fp) = start(coord.path());
    let store = Store::new(coord.path());
    let ca = coordinator::ca(coord.path()).unwrap();
    let dirs: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
    let [cpu_box, gpu_box, dev] = [0, 1, 2].map(|i| Local::new(dirs[i].path()));
    let mut ids = Vec::new();
    for (l, name) in [
        (&cpu_box, "cpu-box"),
        (&gpu_box, "gpu-box"),
        (&dev, "dev-pc"),
    ] {
        let m = l.join(&url, &fp, name).unwrap();
        store.approve(&m.id, &ca, None, SHELL).unwrap();
        l.refresh().unwrap();
        ids.push(m.id);
    }
    store.set_node(&ids[0], true, SHELL).unwrap();
    store.set_node(&ids[1], true, SHELL).unwrap();
    let report = |l: &Local, cpus: f64, gpus: Vec<Gpu>| {
        l.report(&Report {
            sharing: true,
            cpus,
            memory: 48 * GIB,
            api: Some("https://127.0.0.1:1".into()),
            dedicated: true,
            disk_free: Some(900 * GIB),
            gpus,
            ..Report::default()
        })
        .unwrap();
    };
    // The node without a GPU has the more free capacity: by CPU and memory
    // alone it would rank first.
    report(&cpu_box, 12.0, Vec::new());
    report(
        &gpu_box,
        8.0,
        vec![Gpu {
            id: "GPU-a".into(),
            name: "gpu".into(),
            memory: 16 * GIB,
            offered: true,
            ..Gpu::default()
        }],
    );

    // The placement: as `devstack pool placement --profile face` asks.
    let order = dev
        .placement("shop", "train", face(), Some(face()), Some("face"))
        .unwrap();
    let by = |n: &str| order.iter().find(|p| p.name == n).unwrap();
    assert!(by("gpu-box").eligible, "{order:?}");
    assert!(!by("cpu-box").eligible, "{order:?}");
    assert!(
        by("cpu-box").why.contains("no GPU with 14.0 GiB"),
        "{order:?}"
    );

    // `up --on pool`: the coordinator chooses the node with the GPU.
    let o = dev.lease(&ask("pool")).unwrap();
    assert_eq!(o.node.name, "gpu-box");

    // Named onto the node without one: refused, with the reason.
    let e = dev.lease(&ask("cpu-box")).unwrap_err().to_string();
    assert!(e.starts_with("409") && e.contains("no GPU"), "{e}");

    // Its GPU held by that offer, no node is left: the refusal names it.
    report(&gpu_box, 8.0, Vec::new());
    let e = dev.lease(&ask("pool")).unwrap_err().to_string();
    assert!(
        e.starts_with("409") && e.contains("1 GPU with 14.0 GiB"),
        "{e}"
    );
}
