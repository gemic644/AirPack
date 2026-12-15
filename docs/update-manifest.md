# 更新清单

`airpack self-update check <source>` 读取清单并比较版本，`apply <source> [-o 目录] -y` 下载、校验并替换程序。
`source` 可以是本地文件路径，也可以是 `http(s)://` URL；URL 使用系统的 `curl` 下载。

清单是 JSON：

```json
{
  "version": "0.2.0",
  "url": "AirPack-0.2.0.zip",
  "sha256": "小写十六进制 SHA-256",
  "notes": "可选的发布说明"
}
```

- `url` 可以是绝对 URL/路径，也可以相对于清单的位置（清单为 URL 时相对于清单 URL 的目录）。
- 更新包是 zip，根目录下放 `airpack.exe`、`airpack-app.exe`，可选 `airpack_shell.dll`（Linux 为 `airpack`、`airpack-app`）。
- 只接受这几个固定文件名；`sha256` 必须匹配，否则不写入任何文件。
- 默认替换当前程序所在目录；`-o` 可指定其他目录。Windows 上若程序正在运行，会写出 `.new` 文件和
  `airpack-update.cmd`，退出后由该脚本完成替换并重启界面。
- 版本比较按点分数字段进行（`0.2.0` > `0.1.9`），预发布后缀只参与数字部分。

发布时先生成 zip，再计算 `sha256sum AirPack-0.2.0.zip`，最后更新清单。HTTP 示例：

```bash
airpack self-update check https://example.com/AirPack/manifest.json
airpack self-update apply https://example.com/AirPack/manifest.json -y
```
