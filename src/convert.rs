use std::path::Path;

use serde_json::Value;

use crate::config::{Config, ForkConfig, NotifyWatchdog};

fn strip_comments(s: &str) -> String {
    let (mut out, mut chars) = (String::with_capacity(s.len()), s.chars().peekable());
    let mut in_str = false;
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            if c == '\\' {
                out.extend(chars.next());
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_str = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut prev = ' ';
                for c in chars.by_ref() {
                    if prev == '*' && c == '/' {
                        break;
                    }
                    prev = c;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

// .net accepts them in appsettings.json, serde_json doesn't
fn strip_trailing_commas(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let (mut in_str, mut escaped) = (false, false);
    for (i, c) in s.char_indices() {
        if in_str {
            in_str = escaped || c != '"';
            escaped = !escaped && c == '\\';
        } else if c == '"' {
            in_str = true;
        } else if c == ',' && s[i + 1..].trim_start().starts_with(['}', ']']) {
            continue;
        }
        out.push(c);
    }
    out
}

fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn s(v: &Value, key: &str) -> Option<String> {
    get(v, key)?.as_str().map(str::to_owned)
}

pub fn convert(json: &str) -> anyhow::Result<String> {
    let root: Value = serde_json::from_str(&strip_trailing_commas(&strip_comments(json)))?;
    let mut cfg: Config = toml::from_str("")?;

    cfg.base_url = s(&root, "BaseUrl");
    cfg.path_base = s(&root, "PathBase").filter(|p| !p.is_empty());

    if let Some(m) = get(&root, "Manifest") {
        if let Some(p) = s(m, "FileDiskPath") {
            cfg.storage.builds = p.into();
        }
        if let Some(t) = get(m, "InProgressPublishTimeoutMinutes").and_then(Value::as_u64) {
            cfg.publish.in_progress_timeout_minutes = t;
        }
        for (name, f) in get(m, "Forks")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let d = ForkConfig::default();
            let fc = ForkConfig {
                update_token: s(f, "UpdateToken"),
                client_zip_name: s(f, "ClientZipName").unwrap_or(d.client_zip_name),
                server_zip_name: s(f, "ServerZipName").unwrap_or(d.server_zip_name),
                notify_watchdogs: get(f, "NotifyWatchdogs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|w| NotifyWatchdog {
                        watchdog_url: s(w, "WatchdogUrl").unwrap_or_default(),
                        instance: s(w, "Instance").unwrap_or_default(),
                        api_token: s(w, "ApiToken").unwrap_or_default(),
                    })
                    .collect(),
                private: get(f, "Private").and_then(Value::as_bool).unwrap_or(false),
                private_users: get(f, "PrivateUsers")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                    .collect(),
                prune_builds_days: get(f, "PruneBuildsDays")
                    .and_then(Value::as_u64)
                    .map_or(d.prune_builds_days, |v| v as u32),
                display_name: s(f, "DisplayName"),
                builds_page_link: s(f, "BuildsPageLink"),
                builds_page_link_text: s(f, "BuildsPageLinkText"),
                ..d
            };
            cfg.forks.insert(name.clone(), fc);
        }
    }

    if let Some(c) = get(&root, "Cdn") {
        let cdn = &mut cfg.cdn;
        cdn.default_fork = s(c, "DefaultFork");
        let b = |k, d: bool| get(c, k).and_then(Value::as_bool).unwrap_or(d);
        let i = |k, d: i64| get(c, k).and_then(Value::as_i64).unwrap_or(d);
        cdn.stream_compress = b("StreamCompress", cdn.stream_compress);
        cdn.blob_compress = b("BlobCompress", cdn.blob_compress);
        cdn.send_pre_compressed = b("SendPreCompressed", cdn.send_pre_compressed);
        cdn.log_requests = b("LogRequests", cdn.log_requests);
        cdn.stream_compress_level =
            i("StreamCompressLevel", cdn.stream_compress_level as i64) as i32;
        cdn.blob_compress_level = i("BlobCompressLevel", cdn.blob_compress_level as i64) as i32;
        cdn.manifest_compress_level =
            i("ManifestCompressLevel", cdn.manifest_compress_level as i64) as i32;
        cdn.blob_compress_savings_threshold = i(
            "BlobCompressSavingsThreshold",
            cdn.blob_compress_savings_threshold as i64,
        ) as usize;
        if let Some(r) = get(c, "AutoStreamCompressRatio").and_then(Value::as_f64) {
            cdn.auto_stream_compress_ratio = r as f32;
        }
    }

    cfg.validate()?;
    Ok(toml::to_string_pretty(&cfg)?)
}

pub fn convert_file(path: &Path) -> anyhow::Result<String> {
    convert(&std::fs::read_to_string(path)?)
}

#[cfg(test)]
mod tests {
    #[test]
    fn converts_dev_appsettings() {
        let json = r#"{
          // comment
          "Manifest": {
            "FileDiskPath": "../testData",
            "Forks": {
              "test": {
                "UpdateToken": "foobar",
                "NotifyWatchdogs": [{ "WatchdogUrl": "http://localhost:5000/", "Instance": "syndicate_mothership", "ApiToken": "Honk" }],
                "Private": true,
                "PrivateUsers": { "foobar": "baz" },
                "DisplayName": "Test Fork",
              },
            },
          },
          "Cdn": { "DatabaseFileName": "content.db", "StreamCompressLevel": 3, "DefaultFork": "test" },
          "BaseUrl": "http://localhost:5123/"
        }"#;
        let out = super::convert(json).unwrap();
        let cfg: crate::config::Config = toml::from_str(&out).unwrap();
        assert_eq!(cfg.cdn.stream_compress_level, 3);
        assert_eq!(cfg.forks["test"].private_users["foobar"], "baz");
        assert_eq!(
            cfg.forks["test"].notify_watchdogs[0].instance,
            "syndicate_mothership"
        );
        assert_eq!(cfg.base_url.as_deref(), Some("http://localhost:5123/"));
    }
}
