//! 可扩展的 LSP 语言与下载清单，独立于语法高亮的语言集合。

use super::*;

pub(super) fn read_languages(
    value: &Json,
    name: &str,
    out: &mut BTreeMap<String, LspLanguage>,
    problems: &mut Vec<String>,
) {
    let Some(entries) = value.as_object() else {
        problems.push(t!("config-not-object", name = name));
        return;
    };
    for (id, value) in entries {
        let parsed = (|| {
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                return None;
            }
            let fields = value.as_object()?;
            if fields.keys().any(|key| {
                !["extensions", "command", "rootMarkers", "downloads"].contains(&key.as_str())
            }) {
                return None;
            }
            let strings = |key| -> Option<Vec<String>> {
                match value.get(key) {
                    None => Some(Vec::new()),
                    Some(value) => value
                        .as_array()?
                        .iter()
                        .map(|v| Some(v.as_str()?.to_owned()))
                        .collect(),
                }
            };
            let extensions = strings("extensions")?;
            if extensions
                .iter()
                .any(|s| s.is_empty() || s.contains(['.', '/', '\\']))
            {
                return None;
            }
            let command = value.get("command")?.as_str()?.trim().to_owned();
            if command.is_empty() {
                return None;
            }
            let root_markers = strings("rootMarkers")?;
            if root_markers
                .iter()
                .any(|s| s.is_empty() || s.contains(['/', '\\']) || s == "..")
            {
                return None;
            }
            let mut downloads = BTreeMap::new();
            if let Some(items) = value.get("downloads") {
                for (target, item) in items.as_object()? {
                    if item
                        .as_object()?
                        .keys()
                        .any(|key| !["url", "sha256", "gzip"].contains(&key.as_str()))
                    {
                        return None;
                    }
                    let url = item.get("url")?.as_str()?.to_owned();
                    if !url.starts_with("https://") {
                        return None;
                    }
                    let sha256 = match item.get("sha256") {
                        Some(v) => Some(v.as_str()?.to_owned()),
                        None => None,
                    };
                    if sha256
                        .as_ref()
                        .is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
                    {
                        return None;
                    }
                    let gzip = match item.get("gzip") {
                        Some(v) => v.as_bool()?,
                        None => false,
                    };
                    downloads.insert(target.clone(), LspDownload { url, sha256, gzip });
                }
            }
            Some(LspLanguage {
                extensions,
                command,
                root_markers,
                downloads,
            })
        })();
        match parsed {
            Some(language) => {
                out.insert(id.clone(), language);
            }
            None => problems.push(format!(
                "{name}.{id}: invalid LSP language or download definition"
            )),
        }
    }
}

pub(super) fn languages_json(languages: &BTreeMap<String, LspLanguage>) -> Option<Json> {
    let strings = |items: &[String]| Json::Array(items.iter().cloned().map(Json::String).collect());
    (!languages.is_empty()).then(|| {
        Json::object(languages.iter().map(|(id, language)| {
            let downloads = Json::object(language.downloads.iter().map(|(target, download)| {
                let mut fields = vec![
                    ("url", Json::String(download.url.clone())),
                    ("gzip", Json::Bool(download.gzip)),
                ];
                if let Some(hash) = &download.sha256 {
                    fields.push(("sha256", Json::String(hash.clone())));
                }
                (target, Json::object(fields))
            }));
            (
                id,
                Json::object([
                    ("extensions", strings(&language.extensions)),
                    ("command", Json::String(language.command.clone())),
                    ("rootMarkers", strings(&language.root_markers)),
                    ("downloads", downloads),
                ]),
            )
        }))
    })
}
