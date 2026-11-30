//! Background discovery of installable applications from the configured package sources.
use std::collections::HashSet;
use std::process::{Command, Stdio};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use super::launcher::{Action, Row};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Source { Pacman, Yay, Paru, FlatpakUser, FlatpakSystem, PackageKit, Dnf, Apt }

fn safe(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('-') && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+@-".contains(&b))
}

/// Only app-like queries are sent to package sources, never arbitrary searches or commands.
pub fn query(text: &str) -> Option<String> {
    let text = text.trim().to_ascii_lowercase();
    let text = ["install ", "open ", "app "].iter().find_map(|prefix| text.strip_prefix(prefix)).unwrap_or(&text);
    let words: Vec<_> = text.split_whitespace().collect();
    let common = ["what", "where", "when", "why", "how", "the", "is", "my", "for", "in", "a", "an"];
    if text.len() < 3 || text.len() > 64 || words.is_empty() || words.len() > 3
        || words.iter().any(|word| !safe(word) || common.contains(word)) { return None; }
    Some(words.join(" "))
}

fn command(program: &str, args: &[&str]) -> String {
    Command::new("timeout").args(["8s", program]).args(args).env("LC_ALL", "C")
        .stdin(Stdio::null()).stderr(Stdio::null()).output().ok()
        .filter(|out| out.status.success()).map(|out| String::from_utf8_lossy(&out.stdout).into_owned()).unwrap_or_default()
}
fn available(program: &str) -> bool {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|dir| dir.join(program).is_file())
}
fn matches_package(name: &str, query: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let query = query.replace(' ', "-");
    name == query || ["-bin", "-git", "-appimage"].iter().any(|suffix| name == format!("{query}{suffix}"))
}
fn row(name: &str, package: &str, remote: &str, source: Source, description: &str) -> Row {
    let label = match source {
        Source::Pacman => format!("Pacman · {remote}"),
        Source::Yay | Source::Paru => "AUR".into(),
        Source::FlatpakUser => format!("Flatpak · {remote} · user"),
        Source::FlatpakSystem => format!("Flatpak · {remote} · system"),
        Source::PackageKit => "PackageKit".into(),
        Source::Dnf => "DNF".into(),
        Source::Apt => "APT".into(),
    };
    Row { kind: "install_app".into(), title: format!("Install {name}"), subtitle: format!("{label} · {package}{}", if description.is_empty() { String::new() } else { format!(" · {description}") }), icon: "system-software-install-symbolic".into(), action: Action::InstallApp { source, package: package.into(), remote: remote.into() }, score: 850.0 }
}
fn arch_rows(output: &str, query: &str, source: Source, installed: &HashSet<String>) -> Vec<Row> {
    let mut rows = Vec::new();
    for line in output.lines().filter(|line| !line.starts_with(char::is_whitespace)) {
        let Some(first) = line.split_whitespace().next() else { continue };
        let Some((repo, package)) = first.split_once('/') else { continue };
        if !safe(repo) || !safe(package) || !matches_package(package, query) || installed.contains(package) || line.contains("[installed") { continue; }
        rows.push(row(package, package, repo, source.clone(), ""));
    }
    rows.sort_by_key(|r| (r.title.to_lowercase() != format!("install {query}"), r.title.clone()));
    rows.truncate(4); rows
}
fn flatpak_rows(output: &str, query: &str, source: Source, installed: &HashSet<String>) -> Vec<Row> {
    let mut rows = Vec::new();
    for line in output.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        if fields.len() < 3 { continue; }
        let (name, id) = (fields[0].trim(), fields[1].trim());
        if !safe(id) || installed.contains(id) || !(name.eq_ignore_ascii_case(query) || id.rsplit('.').next().is_some_and(|part| part.eq_ignore_ascii_case(query))) { continue; }
        for remote in fields[2].split(',').map(str::trim).filter(|remote| safe(remote)) {
            rows.push(row(name, id, remote, source.clone(), ""));
        }
    }
    rows.truncate(6); rows
}

fn strip_arch(package: &str) -> &str {
    for arch in ["x86_64", "aarch64", "noarch", "i686", "ppc64le", "s390x", "armv7hl"] {
        if let Some(name) = package.strip_suffix(&format!(".{arch}")) {
            return name;
        }
    }
    package
}

fn dnf_rows(output: &str, query: &str, source: Source) -> Vec<Row> {
    let mut rows = Vec::new();
    for line in output.lines() {
        let Some((package, description)) = line.split_once(" : ") else { continue };
        let package = strip_arch(package.trim());
        if !safe(package) || !matches_package(package, query) { continue; }
        rows.push(row(package, package, "", source.clone(), description.trim()));
    }
    rows.sort_by_key(|row| (row.title.to_lowercase() != format!("install {query}"), row.title.clone()));
    rows.truncate(4);
    rows
}

fn apt_rows(output: &str, query: &str, source: Source) -> Vec<Row> {
    let mut rows = Vec::new();
    for line in output.lines() {
        let Some((package, description)) = line.split_once(" - ") else { continue };
        let package = package.trim();
        if !safe(package) || !matches_package(package, query) { continue; }
        rows.push(row(package, package, "", source.clone(), description.trim()));
    }
    rows.sort_by_key(|row| (row.title.to_lowercase() != format!("install {query}"), row.title.clone()));
    rows.truncate(4);
    rows
}

fn packagekit_rows(output: &str, query: &str, source: Source) -> Vec<Row> {
    let mut rows = Vec::new();
    for line in output.lines() {
        if line.starts_with("Installed") { continue; }
        let fields: Vec<_> = line.split('\t').map(str::trim).collect();
        let Some(id) = fields.iter().find(|field| field.contains(';')) else { continue };
        let mut parts = id.split(';');
        let name = parts.next().unwrap_or("");
        let _version = parts.next();
        let _arch = parts.next();
        let remote = parts.next().unwrap_or("");
        if !safe(name) || !matches_package(name, query) { continue; }
        let description = fields.last().copied().unwrap_or("");
        rows.push(row(name, name, if remote.is_empty() { "PackageKit" } else { remote }, source.clone(), description));
    }
    rows.truncate(6);
    rows
}

pub fn search(query: &str) -> std::sync::mpsc::Receiver<Vec<Row>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    for kind in 0..7 {
        let q = query.to_owned();
        let sender = sender.clone();
        std::thread::spawn(move || {
            let arch_query = q.replace(' ', "-");
            let rows = match kind {
                0 if available("pacman") => { let installed = command("pacman", &["-Qq"]).lines().map(str::to_owned).collect(); arch_rows(&command("pacman", &["-Ss", "--color", "never", "--", &arch_query]), &q, Source::Pacman, &installed) },
                1 if available("yay") || available("paru") => { let (helper, source) = if available("yay") { ("yay", Source::Yay) } else { ("paru", Source::Paru) }; let installed = command("pacman", &["-Qq"]).lines().map(str::to_owned).collect(); arch_rows(&command(helper, &["-Ssa", "--color", "never", "--", &arch_query]), &q, source, &installed) },
                2 | 3 if available("flatpak") => { let (scope, source) = if kind == 2 { ("--system", Source::FlatpakSystem) } else { ("--user", Source::FlatpakUser) }; let installed = command("flatpak", &["list", "--app", "--columns=application"]).lines().map(str::to_owned).collect(); flatpak_rows(&command("flatpak", &["search", scope, "--columns=name,application,remotes", "--", &q]), &q, source, &installed) },
                4 if available("pkcon") && !available("dnf") && !available("apt-cache") => packagekit_rows(&command("pkcon", &["--plain", "search", "name", &q]), &q, Source::PackageKit),
                5 if available("dnf") => dnf_rows(&command("dnf", &["search", "--quiet", &q]), &q, Source::Dnf),
                6 if available("apt-cache") => apt_rows(&command("apt-cache", &["search", "--names-only", &q]), &q, Source::Apt),
                _ => Vec::new(),
            };
            let _ = sender.send(rows);
        });
    }
    receiver
}

/// Open an interactive terminal; the package manager handles authentication and confirmation.
pub fn install(source: &Source, package: &str, remote: &str) -> Result<()> {
    if !safe(package) || !safe(remote) { bail!("invalid package or repository name"); }
    let command = match source {
        Source::Pacman => format!("sudo pacman -S -- {remote}/{package}"),
        Source::Yay => format!("yay -S -- aur/{package}"),
        Source::Paru => format!("paru -S -- aur/{package}"),
        Source::FlatpakUser => format!("flatpak install --user -- {remote} {package}"),
        Source::FlatpakSystem => format!("flatpak install --system -- {remote} {package}"),
        Source::PackageKit => format!("pkcon install {package}"),
        Source::Dnf => format!("sudo dnf install -- {package}"),
        Source::Apt => format!("sudo apt install -- {package}"),
    };
    super::terminal::launch(&command)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn filters_package_results_and_installed_apps() {
        let installed = HashSet::from(["gimp-bin".into()]);
        let rows = arch_rows("extra/gimp 1\n    image editor\nextra/gimp-help-en 1\naur/gimp-bin 1 [installed]\naur/gimp-git 1\n", "gimp", Source::Pacman, &installed);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].title.contains("gimp"));
        let rows = flatpak_rows("Krita\torg.kde.krita\tflathub\nOther\torg.other.Other\tflathub\n", "krita", Source::FlatpakUser, &HashSet::new());
        assert_eq!(rows.len(), 1);
        assert!(rows[0].subtitle.contains("user"));
    }
    #[test] fn rejects_shell_text_and_bad_install_identifiers() {
        assert_eq!(query("open Krita"), Some("krita".into()));
        assert_eq!(query("what is krita"), None);
        assert_eq!(query("Visual Studio Code"), Some("visual studio code".into()));
        assert!(matches_package("visual-studio-code-bin", "visual studio code"));
        assert_eq!(query("krita;touch"), None);
        assert!(install(&Source::Pacman, "x;touch", "extra").is_err());
        assert!(install(&Source::FlatpakUser, "org.kde.krita", "--user").is_err());
        assert!(install(&Source::Dnf, "x;touch", "").is_err());
        assert!(install(&Source::Apt, "-y", "").is_err());
        assert!(install(&Source::PackageKit, "gimp;rm", "").is_err());
    }
    #[test] fn parses_dnf_apt_and_packagekit_results() {
        let rows = dnf_rows(
            "Last metadata expiration check: now\n\
             ================ Name Exactly Matched: gimp ================\n\
             gimp.x86_64 : GNU Image Manipulation Program\n\
             gimp-help-en.noarch : English help for GIMP\n",
            "gimp", Source::Dnf,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subtitle, "DNF · gimp · GNU Image Manipulation Program");

        let rows = apt_rows(
            "gimp - GNU Image Manipulation Program\n\
             gimp-help-en - Documentation for GIMP\n",
            "gimp", Source::Apt,
        );
        assert_eq!(rows.len(), 1);
        assert!(rows[0].subtitle.starts_with("APT · gimp · "));

        let rows = packagekit_rows(
            "Available\tgimp;2.10.38;x86_64;fedora\tGNU Image Manipulation Program\n\
             Installed\tgimp;2.10.38;x86_64;fedora\tGNU Image Manipulation Program\n",
            "gimp", Source::PackageKit,
        );
        assert_eq!(rows.len(), 1);
        assert!(rows[0].subtitle.starts_with("PackageKit · gimp · GNU Image Manipulation Program"));
    }
    #[test] fn strips_only_known_architecture_suffixes() {
        assert_eq!(strip_arch("gimp.x86_64"), "gimp");
        assert_eq!(strip_arch("python3.11-tool.noarch"), "python3.11-tool");
        assert_eq!(strip_arch("gimp"), "gimp");
    }
}
