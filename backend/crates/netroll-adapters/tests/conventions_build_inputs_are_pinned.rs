// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Every outside image the build, CI, the scripts and the compose files pull is
//! named by digest, and every reference to one image is the same reference, so a
//! rebuild starts from the same images. The files are walked when the test runs,
//! so a new workflow, script or compose file is held to this unlisted.

#[path = "support/repo_root.rs"]
mod support_repo_root;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use support_repo_root::{read_repo_file, repo_root};

/// Directories walked whole. `docs/` is left out: a digest in a self-hoster's
/// example would go stale in their copy.
const WALKED_DIRS: [&str; 4] = [".devcontainer", ".github/workflows", "deploy", "scripts"];

/// Files at the root that name an image in a command a person copies.
const DOCUMENTED_COMMANDS: [&str; 2] = ["CONTRIBUTING.md", "mkdocs.yml"];

/// The scripts' own self-tests: a fixture there may name an image that is meant
/// to be wrong.
const SELF_TEST_PREFIX: &str = "scripts/test-";

/// Where the workflow rules apply.
const WORKFLOWS: &str = ".github/workflows/";

/// Registries an image here may come from. A token that starts with one is an
/// image reference wherever it stands. A command that names an image without its
/// registry is not seen, because nothing marks which argument is the image, so
/// commands in scripts and workflows spell the registry out.
const REGISTRIES: [&str; 5] = [
    "docker.io/",
    "ghcr.io/",
    "mcr.microsoft.com/",
    "quay.io/",
    "registry.access.redhat.com/",
];

/// The image this repository publishes: what it builds, not what it builds from.
const OWN_IMAGE: &str = "ghcr.io/nkbooth/netroll";

/// References the walk must find, at least one for each way a file here
/// carries one. A walk or a parser that went blind would otherwise pass.
const KNOWN_REFERENCES: [(&str, &str); 15] = [
    ("Containerfile", "registry.access.redhat.com/ubi9/ubi"),
    (
        "Containerfile",
        "registry.access.redhat.com/ubi9/ubi-minimal",
    ),
    ("Containerfile", "squidfunk/mkdocs-material"),
    (
        ".devcontainer/Containerfile",
        "registry.access.redhat.com/ubi9/ubi",
    ),
    ("compose.yaml", "postgres"),
    ("compose.yaml", "axllent/mailpit"),
    ("deploy/compose.prod.yml", "postgres"),
    (".github/workflows/ci.yml", "postgres"),
    (".github/workflows/ci.yml", "squidfunk/mkdocs-material"),
    ("scripts/dev-cargo.sh", "postgres"),
    ("scripts/resume-check.sh", "postgres"),
    (
        "scripts/docs-capture/run.sh",
        "mcr.microsoft.com/playwright",
    ),
    ("scripts/git-hooks/pre-commit", "ghcr.io/gitleaks/gitleaks"),
    ("CONTRIBUTING.md", "squidfunk/mkdocs-material"),
    ("mkdocs.yml", "squidfunk/mkdocs-material"),
];

/// One place a file names an image.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Reference {
    file: String,
    line: usize,
    text: String,
}

impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{} {}", self.file, self.line, self.text)
    }
}

/// `text` split into its repository, without the Docker Hub prefixes that name
/// the same image, and its pin: the tag and digest exactly as written.
fn split_reference(text: &str) -> (&str, &str) {
    let short = text
        .strip_prefix("docker.io/library/")
        .or_else(|| text.strip_prefix("library/"))
        .or_else(|| text.strip_prefix("docker.io/"))
        .unwrap_or(text);
    let name_start = short.rfind('/').map_or(0, |slash| slash + 1);
    let pin_start = short[name_start..]
        .find([':', '@'])
        .map_or(short.len(), |at| name_start + at);
    short.split_at(pin_start)
}

/// Whether `text` ends in a whole SHA-256 digest.
fn has_digest(text: &str) -> bool {
    text.split_once("@sha256:").is_some_and(|(_, hex)| {
        hex.len() == 64 && hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
    })
}

/// The references in `text` that name their registry, or that a workflow marks
/// with `docker://`. The default of a `${VAR:-image}` expansion counts.
fn registry_references(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && !"._/:@-".contains(c))
        .map(|token| {
            token
                .rsplit_once(":-")
                .map_or(token, |(_, default)| default)
        })
        .map(|token| token.trim_end_matches('.'))
        .filter_map(|token| {
            let marked = token.strip_prefix("docker://");
            let image = marked.unwrap_or(token);
            let named = REGISTRIES
                .iter()
                .find_map(|registry| image.strip_prefix(registry));
            match (named, marked) {
                (Some(path), _) => (!path.is_empty()).then_some(image),
                (None, Some(path)) => (!path.is_empty()).then_some(path),
                (None, None) => None,
            }
        })
        .collect()
}

/// The value of a YAML `line` whose key is `key`, unquoted and without its
/// comment.
fn yaml_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let line = line.trim();
    let value = line
        .strip_prefix("- ")
        .unwrap_or(line)
        .strip_prefix(key)?
        .strip_prefix(':')?;
    let value = value.split(" #").next().unwrap_or(value);
    Some(value.trim().trim_matches(['"', '\'']))
}

/// The image a container file's `line` builds from.
fn from_operand(line: &str) -> Option<&str> {
    let mut words = line.split_whitespace();
    words
        .next()
        .filter(|word| word.eq_ignore_ascii_case("from"))?;
    words.find(|word| !word.starts_with("--"))
}

/// The name a container file's `line` gives the stage it opens, which a later
/// `FROM` may use.
fn stage_name(line: &str) -> Option<&str> {
    from_operand(line)?;
    line.split_whitespace()
        .skip_while(|word| !word.eq_ignore_ascii_case("as"))
        .nth(1)
}

/// The value on `line` that is an image whatever it looks like, because of
/// where it stands.
fn image_operand<'a>(file: &str, line: &'a str) -> Option<&'a str> {
    if is_container_file(file) {
        from_operand(line)
    } else if is_yaml(file) {
        yaml_value(line, "image")
            .or_else(|| yaml_value(line, "container"))
            .filter(|value| !value.is_empty())
    } else {
        None
    }
}

fn file_name(file: &str) -> &str {
    file.rsplit('/').next().unwrap_or(file)
}

fn is_container_file(file: &str) -> bool {
    let name = file_name(file);
    name.contains("Containerfile") || name.contains("Dockerfile")
}

fn is_yaml(file: &str) -> bool {
    file.ends_with(".yml") || file.ends_with(".yaml")
}

/// The images `source`, the contents of `file`, names.
fn image_references(file: &str, source: &str) -> Vec<Reference> {
    let mut stages: BTreeSet<&str> = BTreeSet::new();
    let mut found = Vec::new();
    for (index, line) in source.lines().enumerate() {
        let mut texts = registry_references(line);
        // An operand with no registry is still an image, unless it names a stage
        // or the empty base. One a registry reference sits in is already counted.
        texts.extend(
            image_operand(file, line)
                .filter(|operand| *operand != "scratch" && !stages.contains(operand))
                .filter(|operand| registry_references(operand).is_empty()),
        );
        found.extend(
            texts
                .into_iter()
                .filter(|text| split_reference(text).0 != OWN_IMAGE)
                .map(|text| Reference {
                    file: file.to_owned(),
                    line: index + 1,
                    text: text.to_owned(),
                }),
        );
        // After the line is judged: a `FROM` cannot build from the stage it
        // opens, or from one further down.
        stages.extend(stage_name(line));
    }
    found
}

/// The references among `references` that a registry can answer differently
/// from one pull to the next.
fn floating(references: &[Reference]) -> Vec<String> {
    references
        .iter()
        .filter(|reference| !has_digest(&reference.text))
        .map(ToString::to_string)
        .collect()
}

/// The references to each image that is not pinned alike everywhere.
fn disagreeing(references: &[Reference]) -> Vec<String> {
    let mut pins: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for reference in references {
        let (repository, pin) = split_reference(&reference.text);
        pins.entry(repository).or_default().insert(pin);
    }
    references
        .iter()
        .filter(|reference| pins[split_reference(&reference.text).0].len() > 1)
        .map(ToString::to_string)
        .collect()
}

/// Whether `tool` is `name@1.2.3`: a shorter version still moves.
fn has_whole_version(tool: &str) -> bool {
    tool.split_once('@').is_some_and(|(_, version)| {
        let parts: Vec<&str> = version.split('.').collect();
        parts.len() == 3
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
    })
}

/// The lines of the workflow `source` that install whatever version is newest:
/// a `tool:` without a full version, or anything `@latest`.
fn floating_tools(source: &str) -> Vec<String> {
    source
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter(|line| {
            line.contains("@latest")
                || yaml_value(line, "tool")
                    .is_some_and(|tools| !tools.split(',').map(str::trim).all(has_whole_version))
        })
        .map(str::to_owned)
        .collect()
}

/// Whether `name`, a file at the root, is a container or compose file by its
/// name, so one added there is walked without being listed.
fn is_root_build_file(name: &str) -> bool {
    is_container_file(name) || (is_yaml(name) && name.contains("compose"))
}

/// The files held to these rules, relative to the checkout.
fn walked_files() -> Vec<String> {
    let root = repo_root();
    let mut files: Vec<String> = DOCUMENTED_COMMANDS.map(str::to_owned).to_vec();
    files.extend(
        entries(&root, "")
            .into_iter()
            .filter(|name| root.join(name).is_file() && is_root_build_file(name)),
    );
    let mut pending: Vec<String> = WALKED_DIRS.map(str::to_owned).to_vec();
    while let Some(dir) = pending.pop() {
        for path in entries(&root, &dir) {
            if root.join(&path).is_dir() {
                pending.push(path);
            } else if !path.starts_with(SELF_TEST_PREFIX) {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// The entries of `dir`, as paths from `root`.
fn entries(root: &Path, dir: &str) -> Vec<String> {
    std::fs::read_dir(root.join(dir))
        .unwrap_or_else(|error| panic!("cannot read {dir:?} in the checkout: {error}"))
        .map(|entry| {
            let name = entry.expect("read a directory entry").file_name();
            let name = name.to_str().expect("a UTF-8 file name");
            if dir.is_empty() {
                name.to_owned()
            } else {
                format!("{dir}/{name}")
            }
        })
        .collect()
}

fn tree_references() -> Vec<Reference> {
    walked_files()
        .iter()
        .flat_map(|file| image_references(file, &read_repo_file(file)))
        .collect()
}

/// A digest no registry holds, so moving a real pin never rewrites these rows.
fn digest(fill: char) -> String {
    format!("sha256:{}", fill.to_string().repeat(64))
}

fn texts(file: &str, source: &str) -> Vec<String> {
    image_references(file, source)
        .into_iter()
        .map(|reference| reference.text)
        .collect()
}

fn references(texts: &[String]) -> Vec<Reference> {
    texts
        .iter()
        .enumerate()
        .map(|(index, text)| Reference {
            file: "a-file".to_owned(),
            line: index + 1,
            text: text.clone(),
        })
        .collect()
}

#[test]
fn every_image_is_pinned_by_digest() {
    let floating = floating(&tree_references());

    assert!(
        floating.is_empty(),
        "{} image reference(s) name no digest: {floating:#?}",
        floating.len()
    );
}

#[test]
fn every_reference_to_one_image_is_the_same_reference() {
    let disagreeing = disagreeing(&tree_references());

    assert!(
        disagreeing.is_empty(),
        "images pinned differently in different places; move them together: {disagreeing:#?}"
    );
}

#[test]
fn every_tool_a_workflow_installs_has_a_version() {
    let workflows: Vec<String> = walked_files()
        .into_iter()
        .filter(|file| file.starts_with(WORKFLOWS))
        .collect();
    assert!(
        workflows.iter().any(|file| file.ends_with("/ci.yml"))
            && workflows.iter().any(|file| file.ends_with("/deploy.yml")),
        "the walk missed a workflow that installs tools: {workflows:?}"
    );

    let floating: Vec<String> = workflows
        .iter()
        .flat_map(|file| {
            floating_tools(&read_repo_file(file))
                .into_iter()
                .map(move |line| format!("{file}:{line}"))
        })
        .collect();

    assert!(
        floating.is_empty(),
        "workflow tools that install whatever is newest: {floating:#?}"
    );
}

#[test]
fn the_walk_finds_the_images_it_is_known_to_contain() {
    let found = tree_references();

    let missed: Vec<(&str, &str)> = KNOWN_REFERENCES
        .into_iter()
        .filter(|(file, repository)| {
            !found.iter().any(|reference| {
                reference.file == *file && split_reference(&reference.text).0 == *repository
            })
        })
        .collect();

    assert!(
        missed.is_empty(),
        "never found; the walk or the parser is broken, or the image moved: {missed:#?}"
    );
}

#[test]
fn a_container_or_compose_file_at_the_root_is_walked_by_its_name() {
    let walked = [
        "Containerfile",
        "Containerfile.dev",
        "Dockerfile",
        "tools.Dockerfile",
        "compose.yaml",
        "compose.dev.yaml",
        "docker-compose.yml",
    ];
    let left_out = [
        "mkdocs.yml",
        ".pre-commit-config.yaml",
        "compose.md",
        "README.md",
    ];

    for name in walked {
        assert!(is_root_build_file(name), "{name} is walked");
    }
    for name in left_out {
        assert!(!is_root_build_file(name), "{name} is not walked");
    }
}

#[test]
fn the_walk_leaves_out_the_self_tests() {
    let files = walked_files();
    // Spelled out rather than SELF_TEST_PREFIX, so narrowing that is seen.
    let self_tests: Vec<String> = entries(&repo_root(), "scripts")
        .into_iter()
        .filter(|file| file.starts_with("scripts/test-"))
        .collect();

    assert!(files.iter().any(|file| file == "scripts/dev-cargo.sh"));
    assert!(self_tests.len() > 1, "no self-tests to leave out");
    for file in &self_tests {
        assert!(!files.contains(file), "{file} is walked");
    }
}

#[test]
fn a_reference_is_read_wherever_a_file_can_carry_one() {
    let pinned = format!("docker.io/library/thing:1.2@{}", digest('a'));
    let rows = [
        ("Containerfile", "FROM thing:1".to_owned(), "thing:1"),
        (
            "Containerfile",
            "FROM thing:1 AS build".to_owned(),
            "thing:1",
        ),
        (
            "Containerfile",
            "FROM --platform=linux/amd64 thing:1".to_owned(),
            "thing:1",
        ),
        ("x.Dockerfile", "from thing".to_owned(), "thing"),
        ("Containerfile", format!("FROM {pinned}"), pinned.as_str()),
        (
            "Containerfile",
            "COPY --from=quay.io/a/b:1 /x /x".to_owned(),
            "quay.io/a/b:1",
        ),
        ("compose.yaml", "    image: thing".to_owned(), "thing"),
        (
            "compose.yaml",
            "    image: 'thing:1' # why".to_owned(),
            "thing:1",
        ),
        (
            "compose.yaml",
            format!("    image: \"{pinned}\""),
            pinned.as_str(),
        ),
        ("w.yml", "    - image: thing:1".to_owned(), "thing:1"),
        ("w.yml", "    container: thing:1".to_owned(), "thing:1"),
        ("w.yml", "    uses: docker://thing:1".to_owned(), "thing:1"),
        (
            "w.yml",
            "    image: thing:${TAG}".to_owned(),
            "thing:${TAG}",
        ),
        (
            "compose.yaml",
            "    image: ${THING:-docker.io/a/b:1}".to_owned(),
            "docker.io/a/b:1",
        ),
        (
            "w.yml",
            "      docker run --rm ghcr.io/a/b:1 --flag".to_owned(),
            "ghcr.io/a/b:1",
        ),
        (
            "s.sh",
            "readonly IMAGE=\"mcr.microsoft.com/a:1\"".to_owned(),
            "mcr.microsoft.com/a:1",
        ),
        (
            "s.sh",
            "IMAGE=\"${OVERRIDE:-docker.io/library/thing:1}\"".to_owned(),
            "docker.io/library/thing:1",
        ),
        (
            "s.sh",
            "podman run docker.io/library/thing:$TAG".to_owned(),
            "docker.io/library/thing:",
        ),
        (
            "README.md",
            "Run `registry.access.redhat.com/a/b:1`.".to_owned(),
            "registry.access.redhat.com/a/b:1",
        ),
        (
            "README.md",
            "It pulls quay.io/a/b:1.".to_owned(),
            "quay.io/a/b:1",
        ),
        (
            "s.sh",
            "podman run ghcr.io/a/b_c:1".to_owned(),
            "ghcr.io/a/b_c:1",
        ),
    ];

    let wrong: Vec<_> = rows
        .iter()
        .map(|(file, line, expected)| (line, *expected, texts(file, line)))
        .filter(|(_, expected, found)| found.as_slice() != [(*expected).to_owned()])
        .collect();

    assert!(wrong.is_empty(), "(line, expected, found): {wrong:#?}");
}

#[test]
fn a_line_names_only_the_images_it_would_pull() {
    let rows = [
        ("Containerfile", "FROM thing AS build\nFROM build", 1),
        ("Containerfile", "FROM thing as build\nFROM build", 1),
        (
            "Containerfile",
            "FROM one\nRUN echo as thing\nFROM thing",
            2,
        ),
        // Only a stage above excuses a name: a `FROM` cannot build from itself,
        // or from a stage that does not exist yet.
        ("Containerfile", "FROM thing AS thing", 1),
        ("Containerfile", "FROM thing AS thing\nFROM thing", 1),
        ("Containerfile", "FROM thing\nFROM other AS thing", 2),
        // Every stage above stays usable, not only the last one named.
        (
            "Containerfile",
            "FROM one AS first\nFROM two AS second\nFROM first",
            2,
        ),
        ("Containerfile", "FROM scratch", 0),
        ("compose.yaml", "    image: thing:1 # not quay.io/a/b:1", 2),
        ("Containerfile", "# FROM thing:1", 0),
        ("compose.yaml", "    # image: thing:1", 0),
        ("compose.yaml", "    container_name: thing", 0),
        ("w.yml", "    container:", 0),
        ("w.yml", "    uses: docker://", 0),
        ("w.yml", "    registry: ghcr.io", 0),
        ("w.yml", "    tags: thing:smoke", 0),
        ("w.yml", "    curl https://ghcr.io/v2/a/b", 0),
        ("s.sh", "    image: building", 0),
        ("README.md", "such as `ghcr.io/<owner>/thing`", 0),
        (
            "deploy.yml",
            "IMAGE: ${{ vars.X || 'ghcr.io/nkbooth/netroll' }}",
            0,
        ),
        (
            "compose.yaml",
            "    image: ${REF:-ghcr.io/nkbooth/netroll}:${TAG:-latest}",
            0,
        ),
        (
            "compose.yaml",
            "    image: ghcr.io/nkbooth/netroll-other:1",
            1,
        ),
    ];

    let wrong: Vec<_> = rows
        .iter()
        .map(|(file, source, expected)| (source, *expected, texts(file, source)))
        .filter(|(_, expected, found)| found.len() != *expected)
        .collect();

    assert!(
        wrong.is_empty(),
        "(source, expected count, found): {wrong:#?}"
    );
}

#[test]
fn a_reference_carries_the_line_it_stands_on() {
    let lines: Vec<usize> = image_references("compose.yaml", "a:\n  image: one\n\n  image: two\n")
        .into_iter()
        .map(|reference| reference.line)
        .collect();

    assert_eq!(lines, [2, 4]);
}

#[test]
fn one_image_has_one_repository_however_it_is_spelled() {
    let sha = digest('a');
    let rows = [
        ("thing".to_owned(), ("thing", String::new())),
        ("thing:1".to_owned(), ("thing", ":1".to_owned())),
        ("library/thing:1".to_owned(), ("thing", ":1".to_owned())),
        (
            "docker.io/library/thing:1".to_owned(),
            ("thing", ":1".to_owned()),
        ),
        ("docker.io/a/b:1".to_owned(), ("a/b", ":1".to_owned())),
        ("a/b:1".to_owned(), ("a/b", ":1".to_owned())),
        ("quay.io/a/b:1".to_owned(), ("quay.io/a/b", ":1".to_owned())),
        (
            "localhost:5000/b:1".to_owned(),
            ("localhost:5000/b", ":1".to_owned()),
        ),
        (format!("a/b@{sha}"), ("a/b", format!("@{sha}"))),
        (format!("a/b:1@{sha}"), ("a/b", format!(":1@{sha}"))),
    ];

    let wrong: Vec<_> = rows
        .iter()
        .map(|(text, (repository, pin))| (text, (*repository, pin.as_str()), split_reference(text)))
        .filter(|(_, expected, found)| expected != found)
        .collect();

    assert!(wrong.is_empty(), "(text, expected, found): {wrong:#?}");
}

#[test]
fn only_a_whole_digest_pins_an_image() {
    let whole = digest('a');
    let pinned = [format!("a/b:1@{whole}"), format!("a/b@{whole}")];
    let loose = [
        "a/b".to_owned(),
        "a/b:1".to_owned(),
        "a/b:latest".to_owned(),
        "a/b:1@sha256:".to_owned(),
        format!("a/b:1@{}", &whole[..whole.len() - 1]),
        format!("a/b:1@{whole}a"),
        format!("a/b:1@{}", digest('g')),
        format!("a/b:1@{}", digest('A')),
        format!("a/b:1@{}", whole.replace("sha256", "sha1")),
        format!("a/b:{}", whole.replace(':', "-")),
    ];

    for text in &pinned {
        assert!(has_digest(text), "{text} is pinned");
    }
    for text in &loose {
        assert!(!has_digest(text), "{text} is not pinned");
    }
    let all: Vec<String> = pinned.iter().chain(&loose).cloned().collect();
    assert_eq!(floating(&references(&all)).len(), loose.len());
}

#[test]
fn references_to_one_image_disagree_on_a_tag_or_a_digest() {
    let (one, other) = (digest('a'), digest('b'));
    let agreeing = [
        format!("postgres:18.7@{one}"),
        format!("docker.io/library/postgres:18.7@{one}"),
        format!("a/b:1@{other}"),
    ];
    let odd_ones = [
        format!("postgres:18.7@{other}"),
        format!("postgres:18.6@{one}"),
        format!("postgres@{one}"),
        "postgres:18.7".to_owned(),
    ];

    assert_eq!(disagreeing(&references(&agreeing)), Vec::<String>::new());
    for odd in odd_ones {
        let mut with_odd = agreeing.to_vec();
        with_odd.push(odd.clone());
        assert_eq!(
            disagreeing(&references(&with_odd)).len(),
            3,
            "every postgres reference is named, and a/b is not, beside {odd}"
        );
    }
}

#[test]
fn a_workflow_tool_needs_a_whole_version() {
    let floating = [
        "tool: cargo-thing",
        "    - tool: cargo-thing",
        "tool: cargo-thing # 1.2.3",
        "tool: cargo-thing@latest",
        "tool: cargo-thing@1",
        "tool: cargo-thing@1.2",
        "tool: cargo-thing@1.2.x",
        "tool: cargo-thing@1.2.3.4",
        "tool: cargo-thing@1.2.",
        "tool: cargo-thing@",
        "tool: cargo-thing@1.2.3,cargo-other",
        "tool: |",
        "tool: ${{ matrix.tool }}",
        "run: npm install -g npm@latest",
        "- run: npx thing@latest --flag",
    ];
    let pinned = [
        "tool: cargo-thing@1.2.3",
        "tool: 'cargo-thing@1.2.3' # why",
        "tool: cargo-thing@1.2.3, cargo-other@4.5.6",
        "run: npm install -g npm@12.2.3",
        "    # npm@latest is what this used to install",
        "toolchain: stable",
        "tags: thing:latest",
    ];

    let missed: Vec<_> = floating
        .into_iter()
        .filter(|line| floating_tools(line).len() != 1)
        .collect();
    let refused: Vec<_> = pinned
        .into_iter()
        .filter(|line| !floating_tools(line).is_empty())
        .collect();

    assert!(
        missed.is_empty(),
        "floating, not reported once: {missed:#?}"
    );
    assert!(refused.is_empty(), "pinned, but refused: {refused:#?}");
}
