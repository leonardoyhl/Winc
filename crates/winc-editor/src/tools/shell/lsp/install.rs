//! 本机的按需 LSP 安装：HTTPS 下载、校验、限量解压和原子缓存发布。
#![allow(clippy::disallowed_methods, reason = "安装缓存只访问本机用户目录")]

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use sha2::{Digest, Sha256};
use winc_config::{LspDownload, LspLanguage};

use super::{LspPlace, Shell, VersionCheck, split_command};
use crate::tools::shell::{is_executable, process};

const MAX_BINARY: u64 = 512 << 20;
// 各后台探测共用安装锁；第二个请求取得锁后先检查缓存。
static INSTALL: Mutex<()> = Mutex::new(());

/// 当前平台的下载清单键；不支持的系统或架构返回 None。
pub fn lsp_target() -> Option<String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => return None,
    };
    let system = match std::env::consts::OS {
        "linux" => {
            if cfg!(target_env = "musl") {
                "unknown-linux-musl"
            } else {
                "unknown-linux-gnu"
            }
        }
        "macos" => "apple-darwin",
        "windows" => "pc-windows-msvc",
        _ => return None,
    };
    Some(format!("{arch}-{system}"))
}

/// Rust 的默认运行时清单；只提供元数据，服务器二进制不随编辑器分发。
pub fn rust_language_server() -> LspLanguage {
    let downloads = lsp_target().map(|target| {
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        let url = format!("https://github.com/rust-lang/rust-analyzer/releases/latest/download/rust-analyzer-{target}{suffix}.gz");
        (target, LspDownload { url, sha256: None, gzip: true })
    }).into_iter().collect::<BTreeMap<_, _>>();
    LspLanguage {
        extensions: vec!["rs".into()],
        command: "rust-analyzer".into(),
        root_markers: vec!["Cargo.toml".into(), "rust-project.json".into()],
        downloads,
    }
}

impl Shell {
    /// 准备文档所需的语言服务器，优先使用配置的命令和已有程序，缺少时按清单下载到用户缓存。
    ///
    /// 不在远端或 WSL 项目中安装本机程序。显式 lsp.commands 命令不会被下载替换。
    /// 调用方必须在后台线程调用；curl 应带有应用的代理设置。
    ///
    /// # Errors
    /// 清单不支持本平台、下载失败、校验失败或缓存不可写时返回错误。
    pub fn prepare_lsp_program(
        &self,
        language: &str,
        root: &Path,
        configured: Option<&str>,
        definition: Option<&LspLanguage>,
        mut curl: Command,
    ) -> io::Result<(PathBuf, Vec<String>)> {
        if configured.is_some() {
            return self.lsp_program(language, root, configured);
        }
        if LspPlace::of(root) != LspPlace::Local {
            let command = definition.map(|definition| definition.command.as_str());
            return self.lsp_program(language, root, command);
        }
        let fallback = (language == "rust").then(rust_language_server);
        let definition = definition.or(fallback.as_ref());
        let Some(definition) = definition else {
            return self.lsp_program(language, root, None);
        };
        let (name, args) = split_command(&definition.command)?;
        if let Ok((program, found_args)) =
            self.lsp_program(language, root, Some(&definition.command))
        {
            // rustup 的代理程序可能存在但没有安装 rust-analyzer 组件。
            if name != "rust-analyzer"
                || !args.is_empty()
                || !matches!(
                    self.query_version(&program, &["--version"]),
                    VersionCheck::Failed(_)
                )
            {
                return Ok((program, found_args));
            }
        }
        let target = lsp_target()
            .ok_or_else(|| io::Error::other("LSP downloads are unavailable for this platform"))?;
        let download = definition.downloads.get(&target).ok_or_else(|| {
            io::Error::other(format!("No LSP download for {language} on {target}"))
        })?;
        if !download.url.starts_with("https://") {
            return Err(io::Error::other("LSP download requires HTTPS"));
        }
        let cache = winc_config::files::cache_dir()
            .ok_or_else(|| io::Error::other("No user cache directory"))?;
        let identity = format!(
            "{name}\n{}\n{:?}\n{}",
            download.url, download.sha256, download.gzip
        );
        let digest = format!("{:x}", Sha256::digest(identity.as_bytes()));
        let dir = cache.join("lsp").join(target).join(digest);
        let file_name = Path::new(&name)
            .file_name()
            .ok_or_else(|| io::Error::other("Invalid LSP command"))?;
        let mut program = dir.join(file_name);
        if cfg!(windows) && program.extension().is_none() {
            program.set_extension("exe");
        }
        let _guard = INSTALL.lock().unwrap_or_else(PoisonError::into_inner);
        if is_executable(&program) {
            return Ok((program, args));
        }
        std::fs::create_dir_all(&dir)?;
        let (archive, archive_file) = winc_config::files::create_temporary(&dir, "download", true)?;
        drop(archive_file);
        let cleanup = Temp(archive.clone());
        curl.args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--globoff",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "180",
            "--max-filesize",
            "134217728",
            "--output",
        ])
        .arg(&archive)
        .arg("--url")
        .arg(&download.url)
        .stderr(Stdio::piped());
        let output = process::run(
            &mut curl,
            Vec::new(),
            Duration::from_secs(185),
            &Default::default(),
        )
        .map_err(|e| io::Error::other(format!("LSP download: {e}")))?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "LSP download failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        if std::fs::metadata(&archive)?.len() > 128 << 20 {
            return Err(io::Error::other("LSP archive exceeds download limit"));
        }
        let bytes = std::fs::read(&archive)?;
        let binary = decode(&bytes, download)?;
        let (temporary, mut file) = winc_config::files::create_temporary(&dir, "server", true)?;
        let temporary_cleanup = Temp(temporary.clone());
        file.write_all(&binary)?;
        file.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        }
        drop(file);
        winc_config::files::replace_file(&temporary, &program)?;
        drop(temporary_cleanup);
        drop(cleanup);
        Ok((program, args))
    }
}

fn decode(bytes: &[u8], download: &LspDownload) -> io::Result<Vec<u8>> {
    if let Some(expected) = &download.sha256 {
        let actual = format!("{:x}", Sha256::digest(bytes));
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(io::Error::other("LSP download SHA-256 mismatch"));
        }
    }
    let mut binary = Vec::new();
    let reader: Box<dyn Read + '_> = if download.gzip {
        Box::new(flate2::read::GzDecoder::new(bytes))
    } else {
        Box::new(bytes)
    };
    reader.take(MAX_BINARY + 1).read_to_end(&mut binary)?;
    if binary.is_empty() || binary.len() as u64 > MAX_BINARY {
        return Err(io::Error::other("Invalid LSP binary size"));
    }
    Ok(binary)
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_download_before_unpacking() {
        let bytes = b"server executable";
        let mut download = LspDownload {
            url: "https://example.org/server".into(),
            sha256: Some(format!("{:x}", Sha256::digest(bytes))),
            gzip: false,
        };
        assert_eq!(decode(bytes, &download).unwrap(), bytes);
        download.sha256 = Some("0".repeat(64));
        assert!(
            decode(bytes, &download)
                .unwrap_err()
                .to_string()
                .contains("SHA-256")
        );
    }
    #[test]
    fn decodes_gzip_and_rejects_truncated_downloads() {
        use flate2::{Compression, write::GzEncoder};
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"server executable").unwrap();
        let bytes = encoder.finish().unwrap();
        let download = LspDownload {
            url: "https://example.org/server.gz".into(),
            sha256: None,
            gzip: true,
        };
        assert_eq!(decode(&bytes, &download).unwrap(), b"server executable");
        assert!(decode(&bytes[..bytes.len() - 4], &download).is_err());
        assert!(decode(b"", &download).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn installs_once_reuses_offline_cache_and_preserves_explicit_commands() {
        use crate::test_util::scratch;
        use crate::tools::format::tests::fake_tool;
        let root = scratch("lsp-install-cache");
        let payload = b"#!/bin/sh\necho installed-language-server\n";
        let archive = root.join("server.bin");
        std::fs::write(&archive, payload).unwrap();
        let fetcher = fake_tool(
            &root.join("bin"),
            "fetch",
            r#"
while [ "$#" -gt 0 ]; do
    if [ "$1" = --output ]; then
        cp "$LSP_TEST_ARCHIVE" "$2"
        exit 0
    fi
    shift
done
exit 1
"#,
        );
        let shell = Shell::with_vars(vec![("PATH".into(), root.join("missing").into_os_string())]);
        let definition = LspLanguage {
            command: "winc-test-server --stdio".into(),
            downloads: BTreeMap::from([(
                lsp_target().unwrap(),
                LspDownload {
                    url: format!(
                        "https://example.org/{}-{}",
                        std::process::id(),
                        root.display()
                    ),
                    sha256: Some(format!("{:x}", Sha256::digest(payload))),
                    gzip: false,
                },
            )]),
            ..Default::default()
        };
        let mut curl = Command::new(fetcher);
        curl.env("LSP_TEST_ARCHIVE", &archive);
        let (program, args) = shell
            .prepare_lsp_program("test", &root, None, Some(&definition), curl)
            .unwrap();
        assert_eq!(args, ["--stdio"]);
        assert!(is_executable(&program));
        assert_eq!(std::fs::read(&program).unwrap(), payload);
        // 第二次没有可用下载器，仍直接复用缓存。
        let cached = shell
            .prepare_lsp_program(
                "test",
                &root,
                None,
                Some(&definition),
                Command::new("winc-no-fetcher"),
            )
            .unwrap();
        assert_eq!(cached, (program.clone(), args));
        let explicit = shell.prepare_lsp_program(
            "test",
            &root,
            Some("winc-no-explicit-server"),
            Some(&definition),
            Command::new("winc-no-fetcher"),
        );
        assert_eq!(explicit.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(
            std::fs::read_dir(program.parent().unwrap())
                .unwrap()
                .count(),
            1
        );
        std::fs::remove_dir_all(program.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    /// 手工运行：实际下载官方 rust-analyzer，完成初始化、文档打开和定义跳转。
    #[test]
    #[ignore = "requires network access and a Rust toolchain"]
    fn live_rust_download_initializes_and_resolves_definition() {
        use std::time::Instant;
        use winc_lsp::{Client, Event, Launch, Position, Request, Response, Setup};
        let root = crate::test_util::scratch("live-rust-lsp");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"lsp_smoke\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        let source = "fn greeting() {}\nfn main() { greeting(); }\n";
        let path = root.join("src/main.rs");
        std::fs::write(&path, source).unwrap();
        // 空 PATH 保证经过下载/缓存路径，而非使用开发机现成的 rust-analyzer。
        let shell = Shell::with_vars(vec![("PATH".into(), root.join("missing").into_os_string())]);
        let (program, args) = shell
            .prepare_lsp_program("rust", &root, None, None, Command::new("curl"))
            .unwrap();
        eprintln!("rust-analyzer: {}", program.display());
        let output = Command::new(&program).arg("--version").output().unwrap();
        assert!(output.status.success(), "{:?}", output);
        let mut command = Command::new(program);
        command.args(args);
        let setup = Setup::local(root.clone(), Some(r#"{"checkOnSave":false}"#.into())).unwrap();
        let mut client = Client::start(setup, move || Ok(Launch::Command(command)), || {}).unwrap();
        let until = Instant::now() + Duration::from_secs(45);
        loop {
            let mut ready = false;
            for event in client.drain() {
                match event {
                    Event::Ready(caps) => {
                        assert!(caps.definition);
                        ready = true;
                    }
                    Event::Stopped { error } => panic!("{error:?}: {}", client.stderr()),
                    _ => {}
                }
            }
            if ready {
                break;
            }
            assert!(
                Instant::now() < until,
                "initialization: {}",
                client.stderr()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let uri = winc_lsp::file_uri(&path).unwrap();
        client.did_open(uri.clone(), "rust".into(), 1, ropey::Rope::from_str(source));
        let mut requested = false;
        loop {
            if !requested {
                client
                    .request(
                        uri.clone(),
                        0,
                        Request::Definition(Position {
                            line: 1,
                            character: 14,
                        }),
                        Duration::from_secs(10),
                    )
                    .unwrap();
                requested = true;
            }
            let mut found = false;
            for event in client.drain() {
                match event {
                    Event::Response {
                        result: Ok(Response::Definition(locations)),
                        ..
                    } if !locations.is_empty() => {
                        assert_eq!(locations[0].range.start.line, 0);
                        found = true;
                    }
                    Event::Response { .. } => requested = false,
                    Event::Stopped { error } => panic!("{error:?}: {}", client.stderr()),
                    _ => {}
                }
            }
            if found {
                break;
            }
            assert!(Instant::now() < until, "definition: {}", client.stderr());
            std::thread::sleep(Duration::from_millis(100));
        }
        client.did_close(uri);
        client.shutdown();
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if client
                .drain()
                .iter()
                .any(|event| matches!(event, Event::Stopped { .. }))
            {
                break;
            }
            assert!(Instant::now() < until, "shutdown");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
