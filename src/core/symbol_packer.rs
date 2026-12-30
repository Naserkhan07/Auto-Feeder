use regex::Regex;
use std::collections::BTreeMap;

pub fn build_symbol_table(files: &BTreeMap<String, String>) -> String {
    let export_re = Regex::new(
        r"(?m)^(?:export\s+(?:default\s+)?(?:async\s+)?(?:function|const|let|class|interface|type|enum)\s+[A-Za-z0-9_]+|pub\s+(?:async\s+)?(?:fn|struct|enum|trait|type|const)\s+[A-Za-z0-9_]+|def\s+[A-Za-z0-9_]+|class\s+[A-Za-z0-9_]+)"
    ).unwrap();

    let mut sections = Vec::new();
    for (path, content) in files {
        let mut symbols: Vec<String> = export_re
            .find_iter(content)
            .map(|m| m.as_str().trim().to_string())
            .collect();
        symbols.dedup();

        if symbols.is_empty() {
            sections.push(format!("- `{path}` ({} lines)", content.lines().count()));
        } else {
            sections.push(format!("- `{path}`: {}", symbols.join(", ")));
        }
    }
    sections.join("\n")
}