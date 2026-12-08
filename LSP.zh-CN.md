# 语言服务器（LSP）

Winc 通过标准 LSP 子进程提供补全、诊断、悬停、定义和引用跳转、重命名、代码操作、格式化、语义着色及内联提示。编辑器不打包语言服务器二进制。语言服务器模块和自动启动默认开启；已有配置中的显式开关继续生效。

## Rust

打开 `.rs` 文件后，Winc 在后台识别 Cargo 工作区，优先使用登录环境中可运行的 `rust-analyzer`。未安装时，从 rust-lang/rust-analyzer 的官方 GitHub Release 下载当前平台的可执行文件，解压到 Winc 用户缓存中的 `lsp/`，然后初始化服务器并同步文档。即使 PATH 中只有缺少组件的 rustup 代理，也会回退到下载。

需要系统的 `curl`，网络请求沿用 Winc 的代理设置。Rust 项目的分析仍需要 Rust/Cargo 工具链；服务器的下载不安装工具链。下载支持 x86_64 和 aarch64 的 Linux、macOS、Windows，实际可用平台取决于发布方提供的文件。

缓存位于 Linux `$XDG_CACHE_HOME/winc/lsp`（默认 `~/.cache/winc/lsp`）、macOS `~/Library/Caches/winc/lsp`、Windows `%LOCALAPPDATA%\winc\cache\lsp`；便携版位于 `data/cache/lsp`。已下载版本离线复用，不在每次启动时检查更新。删除对应缓存即可在下次使用时重新下载。下载或校验失败会显示在状态栏的悬停说明中；通过服务器菜单重新查找/启动重试。

## 扩展语言

在用户 `config.json` 的 `lsp.languages` 中添加语言，不需要修改或重新编译 Winc，也不要求先添加高亮语法。以下为配置格式示例，地址需替换为实际服务器发布地址：

```json
{
  "lsp": {
    "enabled": true,
    "autoStart": true,
    "languages": {
      "examplelang": {
        "extensions": ["example", "exl"],
        "command": "example-language-server --stdio",
        "rootMarkers": ["example.json"],
        "downloads": {
          "x86_64-unknown-linux-gnu": {
            "url": "https://example.org/releases/v1/server.gz",
            "gzip": true,
            "sha256": "替换为下载文件的64位十六进制SHA-256"
          }
        }
      }
    }
  }
}
```

- 清单键作为 LSP `languageId`，支持小写字母、数字和连字符。
- `extensions` 不含点，不区分大小写；优先于内置的后缀识别。未命中时沿用编辑器当前的语言。
- `command` 使用已有 LSP 命令的引号和参数语法；优先查找已安装程序。下载保存为命令中的可执行文件名，参数原样传递。
- `rootMarkers` 可省略；指定时在打开的文件夹或版本库边界内查找项目根目录。未找到标记时回退到文件夹或文件所在目录。
- `downloads` 可省略，表示只使用已安装程序。键是平台三元组，如 `aarch64-apple-darwin` 或 `x86_64-pc-windows-msvc`。只下载当前平台的文件。
- `gzip: true` 表示 gzip 压缩的单个可执行文件；默认 `false` 表示原始可执行文件。暂不支持 tar/zip、多文件或 npm 包安装。
- `sha256` 可选，填写时必须是下载文件（解压前）的完整 SHA-256。推荐固定版本 URL 并填写校验值。

清单更新后会重新识别和关联打开的文档。不同语言可以共用同一个程序；同一工作区、命令、参数及初始化配置复用一个服务器进程。

`lsp.commands` 继续支持按语言显式指定一条或多条服务器命令，优先于清单；显式命令缺失时报告错误，不会用下载替换。`lsp.servers` 继续按可执行文件名配置 `settings`、`initializationOptions` 和 `env`。

本次自动下载仅用于本机项目。WSL 和远端项目继续在文件所在主机上查找、启动已安装服务器，不会误用本机下载的二进制。

## 开关

设置 `lsp.enabled: false` 关闭 LSP，停止服务器并且不再自动查找或下载。设置 `lsp.autoStart: false` 保留原有的逐项目启用提示；服务器仍在后台按需准备。启用记录和忽略项目记录继续有效。

## 验证

```sh
cargo test -p winc-config -p winc-lsp -p winc-editor --lib
cargo test -p winc-app --lib lsp
# 可选：联网验证真实 Rust 服务器的下载、初始化和定义跳转
cargo test -p winc-editor --lib live_rust_download_initializes_and_resolves_definition -- --ignored --nocapture
```

测试覆盖语言清单解析与写回、未知语言的后缀识别与实际 LSP 文档同步、下载校验、gzip 解压、离线缓存复用和显式命令优先级。常规测试使用本地模拟服务器和下载器，不访问网络。
