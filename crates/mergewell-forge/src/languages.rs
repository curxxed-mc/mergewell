//! A GitHub-style language breakdown computed from a file tree.
//!
//! Like GitHub (linguist), only programming and markup languages count;
//! prose and data (Markdown, JSON, YAML...) and vendored code are skipped.
//! Colours are linguist's.

use crate::browse::{EntryKind, Tree};

#[derive(Debug, Clone, PartialEq)]
pub struct LanguageShare {
    pub name: &'static str,
    /// `0xRRGGBB`.
    pub color: u32,
    pub bytes: u64,
    /// 0–100.
    pub percent: f32,
}

/// Languages by share of bytes, largest first.
pub fn breakdown(tree: &Tree) -> Vec<LanguageShare> {
    let mut totals: Vec<(&'static str, u32, u64)> = Vec::new();
    for entry in tree.entries() {
        if entry.kind != EntryKind::File || is_vendored(&entry.path) {
            continue;
        }
        let (Some((name, color)), Some(size)) = (language_for(&entry.path), entry.size) else {
            continue;
        };
        match totals.iter_mut().find(|(n, _, _)| *n == name) {
            Some(t) => t.2 += size,
            None => totals.push((name, color, size)),
        }
    }
    let sum: u64 = totals.iter().map(|t| t.2).sum();
    if sum == 0 {
        return Vec::new();
    }
    let mut shares: Vec<_> = totals
        .into_iter()
        .map(|(name, color, bytes)| LanguageShare {
            name,
            color,
            bytes,
            percent: bytes as f32 * 100.0 / sum as f32,
        })
        .collect();
    shares.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.name.cmp(b.name)));
    shares
}

fn is_vendored(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    const DIRS: [&str; 6] = [
        "node_modules/",
        "vendor/",
        "third_party/",
        "thirdparty/",
        "gradle/wrapper/",
        ".git/",
    ];
    DIRS.iter()
        .any(|d| lower.starts_with(d) || lower.contains(&format!("/{d}")))
        || matches!(name, "gradlew" | "gradlew.bat" | "mvnw" | "mvnw.cmd")
        || name.ends_with(".min.js")
        || name.ends_with(".min.css")
}

fn language_for(path: &str) -> Option<(&'static str, u32)> {
    let name = path.rsplit('/').next().unwrap_or(path);
    // Gradle build scripts count as build config, not code (as on GitHub).
    if name.ends_with(".gradle.kts") || name.ends_with(".gradle") {
        return None;
    }
    match name {
        "Dockerfile" | "Containerfile" => return Some(("Dockerfile", 0x384d54)),
        "Makefile" | "GNUmakefile" | "makefile" => return Some(("Makefile", 0x427819)),
        "CMakeLists.txt" => return Some(("CMake", 0xDA3434)),
        _ => {}
    }
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => ("Rust", 0xdea584),
        "kt" | "kts" => ("Kotlin", 0xA97BFF),
        "java" => ("Java", 0xb07219),
        "py" | "pyi" => ("Python", 0x3572A5),
        "js" | "mjs" | "cjs" | "jsx" => ("JavaScript", 0xf1e05a),
        "ts" | "mts" | "cts" | "tsx" => ("TypeScript", 0x3178c6),
        "go" => ("Go", 0x00ADD8),
        "c" | "h" => ("C", 0x555555),
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => ("C++", 0xf34b7d),
        "cs" => ("C#", 0x178600),
        "swift" => ("Swift", 0xF05138),
        "m" | "mm" => ("Objective-C", 0x438eff),
        "rb" => ("Ruby", 0x701516),
        "php" => ("PHP", 0x4F5D95),
        "sh" | "bash" | "zsh" | "fish" => ("Shell", 0x89e051),
        "ps1" | "psm1" => ("PowerShell", 0x012456),
        "bat" | "cmd" => ("Batchfile", 0xC1F12E),
        "html" | "htm" => ("HTML", 0xe34c26),
        "css" => ("CSS", 0x663399),
        "scss" | "sass" => ("SCSS", 0xc6538c),
        "vue" => ("Vue", 0x41b883),
        "svelte" => ("Svelte", 0xff3e00),
        "dart" => ("Dart", 0x00B4AB),
        "lua" => ("Lua", 0x000080),
        "zig" => ("Zig", 0xec915c),
        "hs" => ("Haskell", 0x5e5086),
        "ex" | "exs" => ("Elixir", 0x6e4a7e),
        "erl" => ("Erlang", 0xB83998),
        "scala" | "sc" => ("Scala", 0xc22d40),
        "clj" | "cljs" => ("Clojure", 0xdb5855),
        "gradle" | "groovy" => ("Groovy", 0x4298b8),
        "nix" => ("Nix", 0x7e7eff),
        "r" => ("R", 0x198CE7),
        "jl" => ("Julia", 0xa270ba),
        "pl" | "pm" => ("Perl", 0x0298c3),
        "ml" | "mli" => ("OCaml", 0x3be133),
        "fs" | "fsx" => ("F#", 0xb845fc),
        "vim" => ("Vim Script", 0x199f4b),
        "el" => ("Emacs Lisp", 0xc065db),
        "asm" | "s" => ("Assembly", 0x6E4C13),
        "glsl" | "frag" | "vert" | "wgsl" => ("Shader", 0x5686a5),
        "tex" => ("TeX", 0x3D6117),
        "qml" => ("QML", 0x44a51c),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browse::Tree;

    #[test]
    fn counts_code_and_skips_vendored_and_prose() {
        let tree = Tree::from_files([
            ("src/main/kotlin/App.kt".to_string(), Some(900)),
            ("build.gradle.kts".to_string(), Some(100)),
            ("scripts/run.sh".to_string(), Some(250)),
            ("gradlew".to_string(), Some(8_000)),
            (
                "gradle/wrapper/gradle-wrapper.jar".to_string(),
                Some(60_000),
            ),
            ("README.md".to_string(), Some(5_000)),
            ("config.json".to_string(), Some(1_000)),
            ("node_modules/x/index.js".to_string(), Some(99_999)),
            ("web/app.min.js".to_string(), Some(4_000)),
        ]);
        let shares = breakdown(&tree);
        let names: Vec<_> = shares.iter().map(|s| (s.name, s.bytes)).collect();
        assert_eq!(names, [("Kotlin", 900), ("Shell", 250)]);
        assert!((shares[0].percent - 900.0 * 100.0 / 1150.0).abs() < 0.01);
        assert!((shares.iter().map(|s| s.percent).sum::<f32>() - 100.0).abs() < 0.01);
    }

    #[test]
    fn empty_when_no_code() {
        let tree = Tree::from_files([("README.md".to_string(), Some(10))]);
        assert!(breakdown(&tree).is_empty());
    }
}
