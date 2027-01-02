// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Two pins only work beside the locked version they belong to: CI's sqlx-cli
//! and the crate whose offline cache it checks, the docs capture's Playwright
//! image and the npm package that drives its browser. So does `aes`, listed only
//! to switch on key wiping in the copy `aes-gcm` uses.

#[path = "support/repo_root.rs"]
mod support_repo_root;

use support_repo_root::read_repo_file;

/// The string `key` holds in `block`, one package of a Cargo lockfile.
fn toml_string<'a>(block: &'a str, key: &str) -> Option<&'a str> {
    block.lines().find_map(|line| {
        line.strip_prefix(key)?
            .strip_prefix(" = \"")?
            .strip_suffix('"')
    })
}

/// The versions of the crate `name` that the Cargo lockfile `lock` holds.
fn locked_crate_versions<'a>(lock: &'a str, name: &str) -> Vec<&'a str> {
    lock.split("[[package]]")
        .filter(|block| toml_string(block, "name") == Some(name))
        .filter_map(|block| toml_string(block, "version"))
        .collect()
}

/// The entries of `block`'s dependency list: a name, with its version when the
/// lockfile holds more than one.
fn dependencies(block: &str) -> Vec<&str> {
    block
        .lines()
        .skip_while(|line| *line != "dependencies = [")
        .skip(1)
        .take_while(|line| *line != "]")
        .map(|line| line.trim().trim_matches([',', '"']))
        .collect()
}

/// Whether the copy of `dependency` that the crate `user` builds with depends on
/// `feature_crate`, as it does only when the feature that needs it is on.
fn used_copy_depends_on(lock: &str, user: &str, dependency: &str, feature_crate: &str) -> bool {
    let blocks = || lock.split("[[package]]");
    let used = blocks()
        .filter(|block| toml_string(block, "name") == Some(user))
        .flat_map(dependencies)
        .find(|entry| entry.split(' ').next() == Some(dependency));
    let Some(used) = used else { return false };
    let version = used.split(' ').nth(1);

    blocks()
        .filter(|block| toml_string(block, "name") == Some(dependency))
        .filter(|block| version.is_none() || toml_string(block, "version") == version)
        .any(|block| {
            dependencies(block)
                .iter()
                .any(|entry| entry.split(' ').next() == Some(feature_crate))
        })
}

/// The version the npm lockfile `lock` installs at `node_modules/<name>`.
fn locked_npm_version(lock: &str, name: &str) -> Option<String> {
    let lock: serde_json::Value = serde_json::from_str(lock).expect("the npm lockfile is JSON");
    lock["packages"][format!("node_modules/{name}")]["version"]
        .as_str()
        .map(str::to_owned)
}

/// The version of each sqlx-cli install in the workflow `source`; empty for one
/// that names none, so it matches no lockfile.
fn sqlx_cli_versions(source: &str) -> Vec<&str> {
    source
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#') && line.contains("cargo install"))
        .map(|line| line.split_whitespace().collect::<Vec<&str>>())
        .filter(|words| words.contains(&"sqlx-cli"))
        .map(|words| {
            words
                .into_iter()
                .skip_while(|word| *word != "--version")
                .nth(1)
                .unwrap_or_default()
        })
        .collect()
}

/// The Playwright release in the tag of the image the capture `script` runs;
/// empty for an image with no tag.
fn playwright_image_versions(script: &str) -> Vec<&str> {
    script
        .lines()
        .filter_map(|line| line.strip_prefix("readonly PLAYWRIGHT_IMAGE="))
        .map(|image| {
            image
                .split('@')
                .next()
                .and_then(|named| named.split_once(":v"))
                .and_then(|(_, tag)| tag.split('-').next())
                .unwrap_or_default()
        })
        .collect()
}

#[test]
fn ci_checks_the_sqlx_cache_with_the_locked_release() {
    let lock = read_repo_file("backend/Cargo.lock");
    let workflow = read_repo_file(".github/workflows/ci.yml");
    let locked = locked_crate_versions(&lock, "sqlx");
    let installed = sqlx_cli_versions(&workflow);

    assert_eq!(locked.len(), 1, "one sqlx in the lockfile: {locked:?}");
    assert_eq!(
        installed, locked,
        "ci.yml's sqlx-cli and Cargo.lock's sqlx must move together"
    );
}

#[test]
fn the_capture_image_carries_the_locked_playwright() {
    let lock = read_repo_file("frontend/package-lock.json");
    let script = read_repo_file("scripts/docs-capture/run.sh");
    let locked = locked_npm_version(&lock, "playwright").expect("a locked playwright");

    assert_eq!(
        playwright_image_versions(&script),
        [locked.as_str()],
        "docs-capture's PLAYWRIGHT_IMAGE and package-lock.json's playwright must move together"
    );
}

#[test]
fn the_aes_that_encrypts_credentials_wipes_its_keys() {
    let lock = read_repo_file("backend/Cargo.lock");

    assert!(
        used_copy_depends_on(&lock, "aes-gcm", "aes", "zeroize"),
        "backend/Cargo.toml's `aes` must be the release aes-gcm uses, with `zeroize` on"
    );
}

#[test]
fn a_feature_counts_only_on_the_copy_in_use() {
    let package = |name: &str, version: &str, dependencies: &[&str]| {
        let listed: String = dependencies
            .iter()
            .map(|d| format!(" \"{d}\",\n"))
            .collect();
        format!(
            "[[package]]\nname = \"{name}\"\nversion = \"{version}\"\ndependencies = [\n{listed}]\n\n"
        )
    };
    let lock = |packages: &[String]| packages.concat();
    let wipes = |packages: &[String]| used_copy_depends_on(&lock(packages), "user", "dep", "wipe");

    assert!(wipes(&[
        package("dep", "1.0.0", &["other", "wipe"]),
        package("user", "1.0.0", &["dep"]),
    ]));
    assert!(wipes(&[
        package("dep", "1.0.0", &["wipe 3.0.0"]),
        package("dep", "2.0.0", &["other"]),
        package("user", "1.0.0", &["dep 1.0.0"]),
    ]));
    assert!(!wipes(&[
        package("dep", "1.0.0", &["other"]),
        package("dep", "2.0.0", &["wipe"]),
        package("user", "1.0.0", &["dep 1.0.0", "wipe"]),
    ]));
    assert!(!wipes(&[
        package("dep", "1.0.0", &["wiper"]),
        package("user", "1.0.0", &["dep"]),
    ]));
    assert!(!wipes(&[
        package("dep", "1.0.0", &["wipe"]),
        package("user", "1.0.0", &["dep-core"]),
    ]));
}

#[test]
fn a_crate_is_found_by_its_whole_name() {
    let lock = r#"
version = 4

[[package]]
name = "thing"
version = "1.2.3"
dependencies = [
 "other",
]

[[package]]
name = "thing-core"
version = "4.5.6"

[[package]]
name = "my-thing"
version = "7.8.9"

[[package]]
name = "twice"
version = "1.0.0"

[[package]]
name = "twice"
version = "2.0.0"
"#;

    assert_eq!(locked_crate_versions(lock, "thing"), ["1.2.3"]);
    assert_eq!(locked_crate_versions(lock, "thing-core"), ["4.5.6"]);
    assert_eq!(locked_crate_versions(lock, "twice"), ["1.0.0", "2.0.0"]);
    assert!(locked_crate_versions(lock, "other").is_empty());
}

#[test]
fn an_npm_package_is_read_at_the_top_level() {
    let lock = r#"{
        "version": "9.9.9",
        "packages": {
            "": { "version": "0.0.0", "devDependencies": { "thing": "^1.0.0" } },
            "node_modules/a/node_modules/thing": { "version": "0.9.0" },
            "node_modules/thing": { "version": "1.2.3" },
            "node_modules/z/node_modules/thing": { "version": "9.0.0" }
        }
    }"#;

    assert_eq!(locked_npm_version(lock, "thing").as_deref(), Some("1.2.3"));
    assert_eq!(locked_npm_version(lock, "absent"), None);
}

#[test]
fn a_sqlx_cli_install_yields_the_version_it_names() {
    let rows = [
        (
            "run: cargo install sqlx-cli --version 1.2.3 --locked",
            vec!["1.2.3"],
        ),
        (
            "run: cargo install --locked sqlx-cli --version 1.2.3",
            vec!["1.2.3"],
        ),
        ("run: cargo install sqlx-cli --locked", vec![""]),
        ("# cargo install sqlx-cli --version 1.2.3", vec![]),
        ("    # run: cargo install sqlx-cli --version 1.2.3", vec![]),
        ("run: cargo install sqlx-cli-extra --version 1.2.3", vec![]),
        ("run: cargo install other --version 1.2.3", vec![]),
        ("name: install sqlx-cli", vec![]),
        (
            "cargo install sqlx-cli --version 1.2.3\ncargo install sqlx-cli --version 4.5.6",
            vec!["1.2.3", "4.5.6"],
        ),
    ];

    for (source, expected) in rows {
        assert_eq!(sqlx_cli_versions(source), expected, "{source}");
    }
}

#[test]
fn a_playwright_image_yields_its_release_and_not_its_digest() {
    let line = |image: &str| format!("readonly PLAYWRIGHT_IMAGE=\"{image}\"");
    let digest = format!("sha256:{}", "a".repeat(64));
    let tagged = line(&format!("example.com/playwright:v1.2.3-noble@{digest}"));
    let untagged = line(&format!("example.com/playwright@{digest}"));

    assert_eq!(playwright_image_versions(&tagged), ["1.2.3"]);
    assert_eq!(playwright_image_versions(&untagged), [""]);
    assert!(playwright_image_versions(&format!("# {tagged}")).is_empty());
    assert!(playwright_image_versions("podman run \"$PLAYWRIGHT_IMAGE\" node").is_empty());
    assert!(playwright_image_versions("readonly OTHER_IMAGE=\"x:v1.2.3-noble\"").is_empty());
}
