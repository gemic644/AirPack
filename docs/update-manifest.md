# 更新清单

`airpack self-update check <source>` 读取清单并比较版本，`apply <source> [-o 目录] -y` 下载、校验并替换程序。
`source` 可以是本地文件路径，也可以是 `http(s)://` URL；URL 使用系统的 `curl` 下载。

清单是 JSON：

```json
{
  "version": "2026.1215.1",
  "url": "AirPack-2026.1215.1-windows-x64-portable.zip",
  "sha256": "小写十六进制 SHA-256",
  "notes": "可选的发布说明"
}
```

- `url` 可以是绝对 URL/路径，也可以相对于清单的位置（清单为 URL 时相对于清单 URL 的目录）。
- 更新包仍是 zip，根目录下放 `airpack.exe`、`airpack-app.exe`、`airpack_shell.dll`（Linux 为 `airpack`、`airpack-app`）；其它文件（例如许可文件）会被忽略。Windows 清单指向 `-portable.zip`，Linux 清单指向 `-linux-x64.zip`；安装包（`setup.exe`、`.msi`、`.AppImage`、`.deb`、`.rpm`、Arch 包）是供直接下载安装的。
- 更新包旁边必须有 minisign 签名 `<zip 文件名>.minisig`（URL 清单从 `<url>.minisig` 下载，本地清单读取同目录文件）。签名的 trusted comment 为 `file:<zip 文件名> version:<version>`；`apply` 会用内置公钥校验签名、核对文件名为清单 `url` 的文件名、版本等于清单 `version`，并校验 `sha256`，任何一项不通过都不会写入文件。
- 只接受这几个固定文件名；`sha256` 必须匹配，否则不写入任何文件。
- 默认替换当前程序所在目录；`-o` 可指定其他目录。Windows 上若程序正在运行，会写出 `.new` 文件和
  `airpack-update.cmd`，退出后由该脚本完成替换并重启界面。
- 版本比较按点分数字段进行（`2026.1215.2` > `2026.1215.1`）。发布工作流只接受三段纯数字版本
  （标签带前导 `v`，清单中的 `version` 不带 `v`），不接受预发布或构建后缀。

## 发布

`.github/workflows/release.yml` 在推送 `v*` 标签或手动触发时发布：

- Windows：`AirPack-<版本>-windows-x64-portable.zip`、`AirPack-<版本>-windows-x64-setup.exe`、`AirPack-<版本>-windows-x64.msi` 与 `manifest.json`；
- Linux：`AirPack-<版本>-linux-x64.zip`（自更新包）、`AirPack-<版本>-linux-x64.AppImage`、`.deb`、`.rpm`、`airpack-<版本>-1-x86_64.pkg.tar.zst` 与 `manifest-linux.json`；
- 所有资产的 `SHA256SUMS`，以及每个文件各自的 `.sha256` 与 minisign `.minisig`；
- GitHub 构建证明（`gh attestation verify <文件> -R gemic644/AirPack`）。

发布前需要在 GitHub Secrets 中配置 `MINISIGN_SECRET_KEY`（minisign 私钥文件全文，可用
`cargo run -p airpack-release -- keygen --secret-out <路径>` 生成）。对应公钥内置在
`crates/airpack-core/src/update.rs`，发布工作流用 `airpack-release sign` 签名并验证签名；Windows
可执行文件不做 Authenticode 签名（与 Arke 当前做法一致），SmartScreen/Smart App Control 可能会
提示或拦截。

清单中的 `url` 使用相对文件名，与清单放在同一目录，因此可以直接使用 GitHub Release 地址：

```bash
airpack self-update check https://github.com/gemic644/AirPack/releases/latest/download/manifest.json
airpack self-update apply https://github.com/gemic644/AirPack/releases/latest/download/manifest.json -y
```

Linux 将 `manifest.json` 换成 `manifest-linux.json`。版本号由标签决定（例如 `v2026.1215.1` 对应
清单 `version` `2026.1215.1`），发布工作流会自动生成 zip、计算 SHA-256 并写入清单。
