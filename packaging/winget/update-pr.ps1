<#
.SYNOPSIS
    Replace the manifests of an open pull request in microsoft/winget-pkgs
    with rendered ones, e.g. to answer a moderator or to move a waiting
    "New package" pull request to the current release.

.DESCRIPTION
    Uses the token in WINGET_CREATE_GITHUB_TOKEN (the secret WINGET_TOKEN,
    of the account whose fork of winget-pkgs carries the pull requests),
    as submit.ps1 does. The pull request must be open, come from that
    account's fork and name the package in its title.

    It checks out only the package's folder of the pull request's branch
    (a sparse, shallow clone: winget-pkgs is large), replaces every version
    in it with the rendered one, commits and pushes as that account, sets
    the title to the version ("New package: ... version X.Y.Z") and, with
    -Comment, answers in the pull request as its author. A branch that holds
    these manifests already gets no commit; title and comment still follow.

    -DryRun clones and stages the change and shows it, without pushing,
    retitling or commenting. -Owner names the account to expect (default:
    the token's).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Manifests,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][int]$Pr,
    [string]$Comment,
    [switch]$DryRun,
    [string]$Owner
)
$ErrorActionPreference = 'Stop'

$id = 'nuetzliches.devstack'
$folder = 'manifests/n/nuetzliches/devstack'

if ($env:WINGET_CREATE_GITHUB_TOKEN) {
    $env:GH_TOKEN = $env:WINGET_CREATE_GITHUB_TOKEN
} elseif (-not $DryRun) {
    throw 'no WINGET_TOKEN'
}
if (-not $Owner) { $Owner = gh api user --jq .login }

$pull = gh api "repos/microsoft/winget-pkgs/pulls/$Pr" | ConvertFrom-Json
if ($pull.state -ne 'open') { throw "#${Pr} is $($pull.state), not open" }
if ($pull.head.repo.owner.login -ne $Owner) { throw "#${Pr} comes from $($pull.head.repo.owner.login)'s fork, not $Owner's" }
if ($pull.title -notmatch "(^|\s)$([regex]::Escape($id))(\s|$)") { throw "#${Pr} ('$($pull.title)') is not about $id" }
$branch = $pull.head.ref
$kind = if ($pull.title -match '^(New package|New version):') { $Matches[1] } else { 'New package' }
$title = "${kind}: $id version $Version"
"#${Pr}: $($pull.title) ($Owner/winget-pkgs, $branch)"

$work = Join-Path ([IO.Path]::GetTempPath()) "winget-pr-$Pr"
if (Test-Path $work) { Remove-Item -Recurse -Force $work }
$auth = @()
if ($env:GH_TOKEN) {
    $basic = [Convert]::ToBase64String([Text.Encoding]::ASCII.GetBytes("x-access-token:$($env:GH_TOKEN)"))
    $auth = @('-c', "http.https://github.com/.extraheader=AUTHORIZATION: basic $basic")
}
# Not named `Git`: PowerShell's names ignore case, and `git` would call it.
function Invoke-CloneGit { & git -C $work @auth @args; if ($LASTEXITCODE -ne 0) { throw "git $($args -join ' ') failed ($LASTEXITCODE)" } }

& git @auth clone --quiet --depth 1 --filter=blob:none --sparse --branch $branch "https://github.com/$Owner/winget-pkgs.git" $work
if ($LASTEXITCODE -ne 0) { throw "could not clone $Owner/winget-pkgs ($branch)" }
Invoke-CloneGit sparse-checkout set $folder

$target = Join-Path $work $folder
if (Test-Path $target) { Get-ChildItem $target | Remove-Item -Recurse -Force }
$dest = Join-Path $target $Version
New-Item -ItemType Directory -Force $dest | Out-Null
Copy-Item (Join-Path $Manifests '*.yaml') $dest
Invoke-CloneGit add -A -- $folder
$staged = & git -C $work diff --cached --stat
$staged

if ($DryRun) {
    "would push to $Owner/winget-pkgs:$branch, set the title to '$title'" + $(if ($Comment) { ' and comment' } else { '' })
    exit 0
}

if ($staged) {
    $user = gh api user | ConvertFrom-Json
    Invoke-CloneGit -c "user.name=$($user.login)" -c "user.email=$($user.id)+$($user.login)@users.noreply.github.com" commit --quiet -m "$id $Version"
    Invoke-CloneGit push --quiet origin "HEAD:$branch"
    "pushed $id $Version to $branch"
} else {
    "$branch holds these manifests already"
}
if ($pull.title -ne $title) {
    gh api -X PATCH "repos/microsoft/winget-pkgs/pulls/$Pr" -f "title=$title" --silent
    "title: $title"
}
if ($Comment) {
    gh api -X POST "repos/microsoft/winget-pkgs/issues/$Pr/comments" -f "body=$Comment" --silent
    'commented'
}
Remove-Item -Recurse -Force $work
