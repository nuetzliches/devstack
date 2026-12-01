//! Profiles (ADR-0041): an overlay chosen when a tree starts, checked like
//! the stack file it makes.

use devstack_config::model::{DataMode, Kind};
use std::path::Path;

const BASE: &str = r#"
version = 1
[stack]
name = "shop"

[services.api]
build  = "dotnet build"
output = "bin"
run    = "dotnet {artifact}/Api.dll"
port   = 5000
env    = { Mode = "dev" }

[services.web]
kind = "devserver"
run  = "npx ng serve --port {port}"
port = 4200

[services.mailer]
run = "mailer"

[commands.e2e]
description = "the end-to-end suite"
steps = [{ exec = "npx playwright test" }]
"#;

fn load(extra: &str) -> Result<devstack_config::Stack, devstack_config::LoadError> {
    devstack_config::from_str(&format!("{BASE}{extra}"), Path::new("devstack.toml"))
}

#[test]
fn a_profile_changes_how_the_stack_runs() {
    let s = load(
        r#"
[profiles.acceptance]
description = "an acceptance run"
workers   = true
data      = "fresh"
env       = { BASE_URL = "{service.web.url}", Mode = "e2e" }
autostart = ["api", "web"]
command   = "e2e"

[profiles.acceptance.services.web]
kind   = "static"
build  = "npm run build"
output = "dist/web/browser"
env    = { NG_ENV = "e2e" }
"#,
    )
    .unwrap();
    // Without it, the stack is as written.
    assert_eq!(s.services["web"].kind, Kind::Devserver);
    assert!(s.profile.is_none());

    let p = s.with_profile("acceptance").unwrap();
    let web = &p.services["web"];
    assert_eq!(web.kind, Kind::Static);
    assert_eq!(web.run, "", "a static service has no run");
    assert_eq!(web.output.as_deref(), Some("dist/web/browser"));
    assert_eq!(web.env["NG_ENV"], "e2e");
    assert_eq!(web.env["BASE_URL"], "{service.web.url}");
    assert_eq!(
        p.services["api"].env["Mode"], "e2e",
        "the profile's env over the service's"
    );
    assert!(p.services["api"].autostart && !p.services["mailer"].autostart);
    let a = p.profile.unwrap();
    assert_eq!(
        (a.name.as_str(), a.workers, a.data, a.command.as_deref()),
        ("acceptance", Some(true), DataMode::Fresh, Some("e2e"))
    );
    assert!(
        p.profiles.contains_key("acceptance"),
        "what else there is stays known"
    );
}

#[test]
fn a_profile_is_checked_like_the_stack_file() {
    // A service or a command that is not there.
    let e = load(
        r#"
[profiles.x.services.nope]
kind = "static"
"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("profiles.x.services.nope") && e.contains("no service"),
        "{e}"
    );
    let e = load("[profiles.x]\ncommand = \"suite\"\nautostart = [\"ghost\"]\n")
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("profiles.x.command") && e.contains("profiles.x.autostart[0]"),
        "{e}"
    );
    // What it makes must hold: a static service needs its output.
    let e = load(
        r#"
[profiles.x.services.web]
kind  = "static"
build = "npm run build"
"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("profiles.x (services.web)") && e.contains("static"),
        "{e}"
    );
    // An unknown key in a profile is an error, not a silent no-op.
    let e = load("[profiles.x]\nworker = true\n")
        .unwrap_err()
        .to_string();
    assert!(e.contains("worker"), "{e}");
    // And so is a profile that is not there.
    let s = load("").unwrap();
    let e = s.with_profile("acceptance").unwrap_err();
    assert!(e[0].message.contains("has none"), "{e:?}");
}

/// A profile that makes a dev server a `static` build (ADR-0041's own
/// example) over one that says how it rebuilds (ADR-0042).
#[test]
fn another_kind_drops_what_only_the_old_one_takes() {
    let text = BASE.replace(
        "port = 4200\n",
        "port = 4200\nrebuild = \"angular\"\nrestart_on = [\"angular.json\"]\nproxy = true\n",
    );
    let s = devstack_config::from_str(
        &format!(
            "{text}\n[profiles.acc.services.web]\nkind = \"static\"\nbuild = \"npm run build\"\noutput = \"dist/web/browser\"\n"
        ),
        Path::new("devstack.toml"),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(s.services["web"].rebuild.is_some());
    let p = s.with_profile("acc").unwrap();
    let web = &p.services["web"];
    assert_eq!(web.kind, Kind::Static);
    assert!(web.rebuild.is_none() && web.restart_on.is_empty() && web.run.is_empty());
    assert_eq!(web.proxy, Some(true));

    // And the other way: a built service made a dev server loses its build.
    let p = load(
        "[profiles.dev.services.api]\nkind = \"devserver\"\nrun = \"dotnet watch run --urls http://localhost:{port}\"\n",
    )
    .unwrap()
    .with_profile("dev")
    .unwrap();
    assert!(p.services["api"].build.is_none() && p.services["api"].output.is_none());
}

#[test]
fn a_profiles_env_takes_the_placeholders_of_a_command() {
    let e = load("[profiles.x]\nenv = { P = \"{port}\" }\n")
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("profiles.x.env.P") && e.contains("not available in a command"),
        "{e}"
    );
    load("[profiles.x]\nenv = { U = \"{service.api.url}\", L = \"{lane}\" }\n").unwrap();
}

/// Two Compose groups for `skip` (ADR-0058): one with a heavy search engine,
/// one with the database and a scanner.
const WITH_COMPOSE: &str = r#"
[compose.search]
project  = "shop-search"
files    = ["deploy/search.yml"]
services = ["engine"]

[compose.app]
project  = "shop-dev"
files    = ["deploy/compose.yml"]
services = ["db", "scanner"]
"#;

#[test]
fn a_profile_leaves_out_containers_groups_and_services() {
    let s = load(&format!(
        r#"{WITH_COMPOSE}
[profiles.lite]
skip = ["compose.search", "compose.app.scanner", "mailer"]
"#
    ))
    .unwrap();
    assert!(
        !s.skips("app", "scanner"),
        "without the profile nothing is left out"
    );
    let p = s.with_profile("lite").unwrap();
    for (g, svc) in [("search", "engine"), ("app", "scanner")] {
        assert!(p.skips(g, svc), "{g}.{svc}");
    }
    assert!(!p.skips("app", "db"));
    assert!(!p.services["mailer"].autostart);
    assert!(p.services["api"].autostart, "the rest starts as written");
    // Still part of the stack: started on demand.
    assert_eq!(p.compose["app"].services, ["db", "scanner"]);
}

#[test]
fn what_a_profile_skips_must_be_there() {
    let e = load(&format!(
        "{WITH_COMPOSE}\n[profiles.lite]\nskip = [\"compose.nope\", \"compose.app.cache\", \"ghost\"]\n"
    ))
    .unwrap_err()
    .to_string();
    for want in [
        "profiles.lite.skip[0]: no compose group `nope`",
        "profiles.lite.skip[1]: `cache` is not started by compose group `app`",
        "profiles.lite.skip[2]: no service `ghost`",
    ] {
        assert!(e.contains(want), "{want}\n{e}");
    }
    let e = load(&format!(
        "{WITH_COMPOSE}\n[profiles.lite]\nautostart = [\"api\"]\nskip = [\"api\"]\n"
    ))
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("profiles.lite.skip[0]") && e.contains("`autostart` too"),
        "{e}"
    );
}

#[test]
fn a_starting_service_cannot_need_a_skipped_containers_address() {
    let svc = r#"
[services.indexer]
run   = "indexer --search {compose.search.engine.9200}"
after = ["compose.search.engine"]
"#;
    let e = load(&format!(
        "{WITH_COMPOSE}{svc}\n[profiles.lite]\nskip = [\"compose.search\"]\n"
    ))
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("profiles.lite (services.indexer.run)")
            && e.contains("leaves `compose.search.engine` out"),
        "{e}"
    );
    // Left out too, or only waited for: fine.
    load(&format!(
        "{WITH_COMPOSE}{svc}\n[profiles.lite]\nskip = [\"compose.search\", \"indexer\"]\n"
    ))
    .unwrap();
    let only_after = r#"
[services.indexer]
run   = "indexer"
after = ["compose.search.engine"]
"#;
    load(&format!(
        "{WITH_COMPOSE}{only_after}\n[profiles.lite]\nskip = [\"compose.search\"]\n"
    ))
    .unwrap();
    // The profile's own env reaches every service.
    let e = load(&format!(
        "{WITH_COMPOSE}\n[profiles.lite]\nskip = [\"compose.app.db\"]\nenv = {{ DB = \"{{compose.app.db.5432}}\" }}\n"
    ))
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("services.api.env.DB") && e.contains("compose.app.db"),
        "{e}"
    );
}

#[test]
fn skip_wants_requires_at_its_first_devstack() {
    use devstack_config::{SKIP_SINCE, validate::warnings};
    let mut s = load(&format!(
        "{WITH_COMPOSE}\n[profiles.lite]\nskip = [\"compose.search\"]\n"
    ))
    .unwrap();
    assert!(
        warnings(&s)
            .iter()
            .any(|i| i.path == "profiles.lite.skip" && i.message.contains(SKIP_SINCE)),
        "{:?}",
        warnings(&s)
    );
    s.stack.requires = Some(SKIP_SINCE.into());
    assert!(warnings(&s).iter().all(|i| i.path != "profiles.lite.skip"));
}

#[test]
fn a_profile_sets_a_services_stop_and_a_static_one_drops_it() {
    let s = load(
        r#"
[services.ocr]
run  = "docker run --rm --init --name ocr{lane_suffix}-{port} -p {port}:8000 ocr:dev"
stop = "docker rm -f ocr{lane_suffix}-{port}"
port = 5100

[profiles.acceptance.services.mailer]
stop = "mailer --stop"

[profiles.acceptance.services.ocr]
kind   = "static"
build  = "npm run build"
output = "dist"
"#,
    )
    .unwrap();
    let a = s.with_profile("acceptance").unwrap();
    assert_eq!(a.services["mailer"].stop.as_deref(), Some("mailer --stop"));
    assert_eq!(a.services["ocr"].stop, None);
    assert!(s.services["mailer"].stop.is_none());
}

#[test]
fn a_static_profile_forwards_paths_to_the_api() {
    use devstack_config::{FORWARD_SINCE, validate::warnings};
    let s = load(
        r#"
[compose.app]
project  = "shop"
files    = ["compose.yml"]
services = ["otel"]

[profiles.acceptance.services.web]
kind    = "static"
build   = "npm run build"
output  = "dist/web"
forward = { "/api" = "{service.api.url}", "/file" = "{service.api.url}", "/otel" = "{compose.app.otel.4318}" }
"#,
    )
    .unwrap();
    let a = s.with_profile("acceptance").unwrap();
    let web = &a.services["web"];
    assert_eq!(web.forward.len(), 3);
    assert_eq!(web.forward["/api"], "{service.api.url}");
    assert!(
        s.services["web"].forward.is_empty(),
        "the dev server keeps its own proxy"
    );
    let w = warnings(&s);
    assert!(
        w.iter()
            .any(|i| i.path == "profiles.acceptance.services.web.forward"
                && i.message.contains(FORWARD_SINCE)),
        "{w:?}"
    );
}

#[test]
fn a_forward_is_checked() {
    let static_web = |forward: &str| {
        load(&format!(
            r#"
[compose.app]
project  = "shop"
files    = ["compose.yml"]
services = ["otel"]

[services.secure]
run    = "secure --port {{port}}"
port   = 5443
health = {{ http = "/health", timeout = "30s", insecure_tls = true }}

[profiles.x]
skip = ["compose.app.otel"]

[profiles.x.services.web]
kind    = "static"
build   = "npm run build"
output  = "dist/web"
forward = {forward}
"#
        ))
        .map(|_| ())
        .map_err(|e| e.to_string())
    };
    assert_eq!(static_web(r#"{ "/api" = "{service.api.url}" }"#), Ok(()));
    assert_eq!(
        static_web(r#"{ "/api" = "http://127.0.0.1:5000/" }"#),
        Ok(())
    );
    assert_eq!(
        static_web(r#"{ "/api" = "${API_URL}" }"#),
        Ok(()),
        "known at the start only"
    );
    for (forward, says) in [
        (r#"{ "api" = "{service.api.url}" }"#, "starts with `/`"),
        (r#"{ "/" = "{service.api.url}" }"#, "every request"),
        (r#"{ "/api/" = "{service.api.url}" }"#, "trailing"),
        (r#"{ "/api" = "{service.api.url}/v1" }"#, "without a path"),
        (r#"{ "/api" = "{service.secure.url}" }"#, "plain HTTP"),
        (
            r#"{ "/api" = "{service.ghost.url}" }"#,
            "no service `ghost`",
        ),
        (r#"{ "/api" = "{service.mailer.url}" }"#, "has no port"),
        (
            r#"{ "/otel" = "{compose.app.otel.4318}" }"#,
            "leaves `compose.app.otel` out",
        ),
    ] {
        let e = static_web(forward).unwrap_err();
        assert!(e.contains("forward") && e.contains(says), "{forward}: {e}");
    }
    // Only a static service forwards.
    let e = load(
        r#"
[profiles.x.services.web]
forward = { "/api" = "{service.api.url}" }
"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("services.web.forward") && e.contains("belongs to `kind = \"static\"`"),
        "{e}"
    );
}

/// A light base and domain profiles on top of it (#661).
const CHAIN: &str = r#"
[profiles.base]
description = "light"
workers     = false
skip        = ["compose.search", "compose.app.scanner", "mailer"]
env         = { SEARCH = "off", SCAN = "off" }
need        = { memory = "4G", cpus = 2 }

[profiles.base.services.api]
env = { Integrations = "off", Level = "info" }

[profiles.search]
extends = "base"
unskip  = ["compose.search"]
env     = { SEARCH = "on" }
need    = { memory = "8G" }

[profiles.search.services.api]
env = { Level = "debug" }
"#;

#[test]
fn a_profile_extends_another() {
    let s = load(&format!("{WITH_COMPOSE}{CHAIN}")).unwrap();
    let p = &s.profiles["search"];
    assert_eq!(p.description.as_deref(), Some("light"), "inherited");
    assert_eq!(p.workers, Some(false));
    assert_eq!(p.skip, ["compose.app.scanner", "mailer"], "less `unskip`");
    assert_eq!(p.env["SEARCH"], "on", "its own value wins");
    assert_eq!(p.env["SCAN"], "off", "the rest is inherited");
    let api = &p.services["api"].env;
    assert_eq!(api["Level"], "debug");
    assert_eq!(api["Integrations"], "off");
    assert_eq!(p.need.memory, Some(8 * 1024 * 1024 * 1024));
    assert_eq!(p.need.cpus, Some(2.0));
    // As the stack it makes.
    let run = s.with_profile("search").unwrap();
    assert!(!run.skips("search", "engine"), "taken back");
    assert!(run.skips("app", "scanner"));
    assert!(!run.services["mailer"].autostart);
    assert_eq!(run.services["api"].env["Level"], "debug");
    assert_eq!(run.services["web"].env["SEARCH"], "on");
    // The base itself stays as written.
    assert_eq!(
        s.profiles["base"].skip,
        ["compose.search", "compose.app.scanner", "mailer"]
    );
}

#[test]
fn several_bases_apply_left_to_right_and_the_profile_last() {
    let s = load(
        r#"
[profiles.a]
env       = { X = "a", Y = "a" }
autostart = ["api"]
skip      = ["mailer"]

[profiles.b]
env     = { X = "b" }
command = "e2e"

[profiles.c]
extends = ["a", "b"]
env     = { Y = "c" }

[profiles.d]
extends = "c"
"#,
    )
    .unwrap();
    let c = &s.profiles["c"];
    assert_eq!(c.env["X"], "b", "the later base wins");
    assert_eq!(c.env["Y"], "c", "the profile's own wins");
    assert_eq!(c.autostart.as_deref(), Some(&["api".to_string()][..]));
    assert_eq!(c.skip, ["mailer"]);
    assert_eq!(c.command.as_deref(), Some("e2e"));
    // A chain: `d` gets what `c` makes.
    assert_eq!(s.profiles["d"].env, c.env);
    assert_eq!(s.profiles["d"].extends, ["c"]);
}

#[test]
fn a_broken_chain_is_an_error() {
    let e = load("[profiles.a]\nextends = \"nope\"\n")
        .unwrap_err()
        .to_string();
    assert!(e.contains("profiles.a.extends: no profile `nope`"), "{e}");
    let e = load("[profiles.a]\nextends = \"b\"\n[profiles.b]\nextends = [\"a\"]\n")
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("profiles.b.extends: profiles extend each other in a circle: `a` -> `b` -> `a`"),
        "{e}"
    );
    let e = load("[profiles.a]\nextends = \"a\"\n")
        .unwrap_err()
        .to_string();
    assert!(e.contains("in a circle: `a` -> `a`"), "{e}");
}

#[test]
fn unskip_takes_back_only_what_is_inherited() {
    let e = load(&format!(
        "{WITH_COMPOSE}{CHAIN}\n[profiles.x]\nextends = \"base\"\nunskip = [\"worker\"]\n"
    ))
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("profiles.x.unskip[0]: `worker` is not in the `skip` of `base`"),
        "{e}"
    );
    let e = load(&format!(
        "{WITH_COMPOSE}{CHAIN}\n[profiles.x]\nextends = \"base\"\nskip = [\"mailer\"]\nunskip = [\"mailer\"]\n"
    ))
    .unwrap_err()
    .to_string();
    assert!(
        e.contains("profiles.x.unskip[0]") && e.contains("`skip` too"),
        "{e}"
    );
    let e = load("[profiles.x]\nunskip = [\"mailer\"]\n")
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("profiles.x.unskip[0]") && e.contains("extends none"),
        "{e}"
    );
}

/// A profile that gives a service another kind does not take what only the
/// base's kind takes: it reads as if written out by hand (#661).
#[test]
fn another_kind_does_not_inherit_the_bases_run() {
    let s = load(
        r#"
[profiles.dev.services.web]
run = "npx ng serve --port {port} --hmr"

[profiles.ship]
extends = "dev"

[profiles.ship.services.web]
kind   = "static"
build  = "npx ng build"
output = "dist"
"#,
    )
    .unwrap();
    let web = &s.profiles["ship"].services["web"];
    assert_eq!(web.kind, Some(Kind::Static));
    assert!(web.run.is_none(), "the dev server's run stays with `dev`");
    let run = s.with_profile("ship").unwrap();
    assert!(run.services["web"].run.is_empty());
    // The same kind keeps what the base gives.
    let s = load(
        "[profiles.dev.services.web]\nrun = \"a\"\n[profiles.x]\nextends = \"dev\"\n[profiles.x.services.web]\nkind = \"devserver\"\n",
    )
    .unwrap();
    assert_eq!(s.profiles["x"].services["web"].run.as_deref(), Some("a"));
}

/// `unskip` brings back one container of a group the base skips as a whole:
/// the others of the group stay skipped (#661).
#[test]
fn unskip_takes_one_container_out_of_a_skipped_group() {
    let s = load(&format!(
        "{WITH_COMPOSE}\n[profiles.lite]\nskip = [\"compose.app\"]\n[profiles.scan]\nextends = \"lite\"\nunskip = [\"compose.app.scanner\"]\n"
    ))
    .unwrap();
    assert_eq!(s.profiles["scan"].skip, ["compose.app.db"]);
    let run = s.with_profile("scan").unwrap();
    assert!(run.skips("app", "db"));
    assert!(!run.skips("app", "scanner"));
}

#[test]
fn extends_wants_requires_at_its_first_devstack() {
    use devstack_config::{EXTENDS_SINCE, validate::warnings};
    let mut s = load(&format!("{WITH_COMPOSE}{CHAIN}")).unwrap();
    let paths = |s: &devstack_config::Stack| -> Vec<String> {
        warnings(s)
            .into_iter()
            .filter(|i| i.message.contains(EXTENDS_SINCE))
            .map(|i| i.path)
            .collect()
    };
    assert_eq!(
        paths(&s),
        ["profiles.search.extends", "profiles.search.unskip"]
    );
    s.stack.requires = Some(EXTENDS_SINCE.into());
    assert!(paths(&s).is_empty());
}

/// Two comparison profiles on one base, each container capped (#666).
#[test]
fn a_profile_limits_containers() {
    let s = load(&format!(
        r#"{WITH_COMPOSE}
[profiles.load]
limits = {{ "compose.app.db" = {{ cpus = 4, memory = "8G" }} }}

[profiles.load-b]
extends = "load"
limits  = {{ "compose.app.scanner" = {{ memory = "512M" }} }}
"#
    ))
    .unwrap();
    let run = s.with_profile("load-b").unwrap();
    let app = run.limits_of("app");
    assert_eq!(app["db"].cpus, Some(4.0), "inherited");
    assert_eq!(app["db"].memory, Some(8 << 30));
    assert_eq!(app["scanner"].memory, Some(512 << 20));
    assert_eq!(app["scanner"].cpus, None);
    assert!(run.limits_of("search").is_empty());
    assert!(s.limits_of("app").is_empty(), "without a profile: none");
    let w: Vec<String> = devstack_config::validate::warnings(&s)
        .into_iter()
        .filter(|i| i.message.contains(devstack_config::LIMITS_SINCE))
        .map(|i| i.path)
        .collect();
    assert!(w.contains(&"profiles.load.limits".to_string()), "{w:?}");
}

#[test]
fn a_limit_names_a_started_container_and_a_size() {
    let e = load(&format!(
        r#"{WITH_COMPOSE}
[profiles.bad.limits]
"api"                 = {{ cpus = 1 }}
"compose.nope.db"     = {{ cpus = 1 }}
"compose.app.cache"   = {{ cpus = 1 }}
"compose.app.db"      = {{ }}
"compose.app.scanner" = {{ cpus = 0 }}
"#
    ))
    .unwrap_err()
    .to_string();
    // What Docker refuses or rounds away is refused here already.
    let small = load(&format!(
        "{WITH_COMPOSE}\n[profiles.tiny.limits]\n\"compose.app.db\" = {{ memory = \"1M\" }}\n\"compose.app.scanner\" = {{ cpus = 0.004 }}\n"
    ))
    .unwrap_err()
    .to_string();
    assert!(
        small.contains("compose.app.db: `memory` is at least 6M"),
        "{small}"
    );
    assert!(
        small.contains("compose.app.scanner: `cpus` is at least 0.01"),
        "{small}"
    );
    for want in [
        "profiles.bad.limits.api: a limit names one container",
        "profiles.bad.limits.compose.nope.db: no compose group `nope`",
        "profiles.bad.limits.compose.app.cache: `cache` is not started",
        "profiles.bad.limits.compose.app.db: names neither",
        "profiles.bad.limits.compose.app.scanner: `cpus` is a number above 0",
    ] {
        assert!(e.contains(want), "{want}: {e}");
    }
}
