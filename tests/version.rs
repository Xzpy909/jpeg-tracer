//! Checks that Cargo.toml and CHANGELOG.md belong together.

#[test]
fn each_version_has_its_own_codename() {
    let settings = include_str!("../Cargo.toml");
    let codename = settings
        .lines()
        .find_map(|line| line.strip_prefix("codename = "))
        .expect("a codename");
    let changes = include_str!("../CHANGELOG.md");
    let titles: Vec<&str> = changes
        .lines()
        .filter(|line| line.starts_with("## "))
        .collect();
    assert_eq!(titles[0], "## Unreleased");
    let version = format!("## {} {codename} (", env!("CARGO_PKG_VERSION"));
    assert!(titles[1].starts_with(&version), "{}", titles[1]);
    let same = titles.iter().filter(|title| title.contains(codename));
    assert_eq!(same.count(), 1);
}
