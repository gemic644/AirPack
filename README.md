# AirPack

[![CI](https://github.com/gemic644/AirPack/actions/workflows/ci.yml/badge.svg)](https://github.com/gemic644/AirPack/actions/workflows/ci.yml)

一个用 Rust 编写的归档工具：命令行与桌面界面，支持创建、解压、测试、更新和浏览多种归档格式。界面使用 [CPUI](https://github.com/DEEIX-AI/cpui) 在 CPU 上渲染，视觉语言参考现代文件管理器（自定义蓝灰冷调中性色底、靛蓝与青蓝强调、32 像素行高），但主题、图标和代码全部为本项目原创。

状态：Linux 与 Windows 均可构建，同一套测试在两个平台运行（CI 在原生 Windows 上运行）。版本号与发布流程见“发布”。

## 功能

| 能力 | 说明 |
|---|---|
| 创建 | 7z、zip、tar、tar.gz、tar.bz2、tar.xz、tar.zst、gz、bz2、xz、zst |
| 读取与解压 | 以上全部，另加只读的 RAR（RAR 1.5–5，未加密）、ISO 9660、Windows CAB、RPM（含 RPM 6 的 stripped cpio 载荷）、CPIO（newc/crc、odc、旧二进制格式，以及 `.cpio.gz`/`.cpio.bz2`/`.cpio.xz`/`.cpio.zst` 和 initramfs 拼接格式）；iOS 的 `.ipa`/`.ipsw` 是 ZIP 容器，按 ZIP 解压 |
| 更新 | 向 zip、7z、tar 系列添加、替换、删除、重命名条目 |
| 分卷 | 创建 `name.7z.001` 等分卷（命令行 `-v` 与压缩面板）；读取时给 `.001` 即自动合并（仅命令行，桌面界面不合并分卷） |
| 自解压 | 把任意归档追加到程序副本后生成 `setup.exe`；双击后自动解压到程序旁的文件夹 |
| 系统集成 | Windows 每用户右键菜单：所有文件和文件夹的 “AirPack” 子菜单（归档文件的打开、解压到...、解压到当前文件夹、解压到 “文件夹名”，以及添加到 7z/zip 归档、添加到压缩文件…，位于“显示更多选项”）；注册为归档文件的可选应用，在 Windows 设置 → 默认应用 → 按文件类型选择默认值时可直接选择 AirPack；Linux 桌面项与 Nautilus 脚本 |
| 安装 | `airpack install` 复制到每用户目录并注册集成；`airpack uninstall` 移除 |
| 自更新 | `airpack self-update` 读取 JSON 清单，校验 SHA-256 与 minisign 签名后替换程序（本地文件或 HTTP，HTTP 依赖 curl）；桌面界面在设置页中提供自动更新与手动检查更新 |
| 加密 | 7z 使用 AES-256（密钥拉伸 2^19 轮，可选加密文件名）；zip 使用 AES-256（WinZip AE-2） |
| 完整性 | `t` 读取每个条目并校验 CRC；RAR 由读取库校验 CRC32/BLAKE2sp |
| 校验和 | `h` 支持 CRC-32、MD5、SHA-1、SHA-256（默认）、SHA-384、SHA-512 |
| 安全 | 条目路径校验、禁止符号链接穿越、解压限额、原子替换、写后核对 |
| 界面 | 打开/浏览归档、目录树、筛选、排序、进入目录、解压（对话框与一键）、新建、追加、删除、重命名、进度与取消、右键菜单与快捷键、深色模式 |
| 预览与打开 | 常驻的详细信息面板显示所选条目的属性，选中单个文件时预览文本或 PNG/JPEG；双击用系统默认程序打开；Windows/macOS 可把列表中的条目或详细信息面板中的所选拖出，拖到文件夹即解压到那里（单个文件、多选与文件夹均可） |
| 命令行 | 7-Zip 风格的 `l`/`t`/`x`/`e`/`a`/`u`/`d`/`rn`/`h`，以及 `-t`/`-mx`/`-p`/`-mhe`/`-o`/`-y`/`-slt` |

## 构建

需要 Rust 1.93 或更新版本。xz 与 zstd 使用随 crate 编译的 C 库，因此还需要 C 编译器：

```bash
cargo build --release -p airpack-cli -p airpack-app
```

产物：

- `target/release/airpack`：命令行（约 3 MB）
- `target/release/airpack-app`：桌面界面（约 12 MB）

Windows 交叉构建（GNU 工具链，需要 `x86_64-w64-mingw32-gcc`）：

```bash
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu -p airpack-cli -p airpack-app
```

产物是 `airpack.exe` 与 `airpack-app.exe`（约 2.9 MB 与 7.1 MB）。

构建时会把应用图标 `release/icons/airpack.ico` 嵌入 `airpack-app.exe`，因此还需要对应工具链的资源编译器：MSVC 用 Windows SDK 的 `rc.exe`，GNU 工具链用 `windres`（随 `x86_64-w64-mingw32-gcc` 提供）。

Windows 的经典资源管理器右键菜单（“显示更多选项”）需要一个 Shell 扩展 DLL：

```powershell
cargo build --release -p airpack-shell
```

生成的 `target\release\airpack_shell.dll` 需要与 `airpack.exe`、`airpack-app.exe` 放在同一目录，
然后运行 `airpack integrate` 注册到当前用户；发布 zip 已包含这个 DLL。它只使用 HKCU 注册表，
不需要 MSIX、管理员权限或证书。

## 命令行

```bash
# 列出、测试、解压
airpack l archive.7z
airpack t archive.7z                 # 校验每个条目
airpack x archive.7z -oout           # 保留目录结构
airpack e archive.7z -oout           # 全部放进一个目录

# 创建
airpack a backup.7z src docs -mx=5
airpack a tuned.7z src -mx=9 -md=256m -ms=1g -mmt=4   # 7z 深度参数
airpack a photos.zip photos -mx=6
airpack a single.txt.gz single.txt   # 单流格式只接受一个文件

# 更新已有归档（写临时文件，核对，原子替换）
airpack a backup.7z new.txt
airpack d backup.7z old.txt
airpack rn backup.7z old.txt new.txt

# 加密
airpack a private.7z src -psecret -mhe=on   # -mhe 只对 7z 有效

# 校验和
airpack h file.bin                    # SHA-256
airpack h file.bin -scrcSHA1          # CRC-32、MD5、SHA-1、SHA-384、SHA-512 亦可

# 分卷：创建 650 MB 一个分卷；读取时给第一个分卷
airpack a backup.7z src -v650m
airpack l backup.7z.001

# 自解压：以 airpack-app 为存根，追加归档
airpack sfx setup.exe backup.7z
./setup.exe        # 双击后解压到 setup/ 文件夹

# 每用户安装（复制到 LocalAppData/Programs 或 ~/.local/share，并注册集成）
airpack install
airpack uninstall

# 自更新：清单示例见 docs/update-manifest.md
airpack self-update check https://example.com/AirPack/manifest.json
airpack self-update apply https://example.com/AirPack/manifest.json -y

# 每用户外壳集成（不需要管理员权限）
airpack integrate
airpack unintegrate
```

退出码沿用 7-Zip 的约定：`0` 成功，`1` 有警告，`2` 失败，`7` 命令行错误，`255` 已取消。

## 界面

```bash
airpack-app archive.7z
```

- Windows 上标题栏由程序自己绘制：左侧是图标和标题，右侧是最小化、最大化或还原、关闭；拖动空白处移动窗口，双击最大化或还原，右键显示系统菜单，与系统标题栏一致，对话框打开时仍可使用。其他平台使用系统标题栏。
- 顶部工具栏：打开、解压到（旁边的箭头提供“解压到当前文件夹”“解压到 <归档名>”“解压所选”）、添加、新建 ｜ 删除、改名；右上角的齿轮按钮（或 Ctrl+,）打开设置页。
- 设置页：外观（跟随系统、浅色、深色）、显示文件夹树、显示详细信息、自动更新开关、GitHub 代理（默认 `https://gh-proxy.org/`，留空则不使用代理），以及当前版本、检查更新和立即更新；设置保存在 `%APPDATA%\AirPack\settings.json`（Windows）或 `$XDG_CONFIG_HOME/airpack/settings.json`（Linux，默认 `~/.config/airpack/settings.json`），可用 `AIRPACK_CONFIG_DIR` 覆盖目录。
- 自动更新：默认开启。启动时读取 GitHub Release 的最新清单（Windows 为 `manifest.json`，Linux 为 `manifest-linux.json`），发现新版本后下载更新包，校验 SHA-256 与 minisign 签名，替换程序并自动重启；GitHub 直连失败时自动改用代理地址（支持 `https://gh-proxy.org/` 这样的前缀，也支持 `{url}` 占位符）；可在设置页关闭自动更新或手动检查，检查或安装失败的原因显示在设置页。
- 路径栏：后退、前进、上一级、归档内面包屑、筛选框；鼠标侧键与 Alt+←/→ 同样后退前进。
- 左侧文件夹树：归档内的目录，可拖动宽度，点击即跳转。
- 表格：名称、大小、压缩后、类型、修改时间；列可排序、可拖动宽度；Ctrl/Shift 多选；点空白处取消选择。
- 右侧详细信息：常驻显示所选条目的属性（类型、大小、压缩后、压缩率、修改时间，以及格式提供时的 CRC-32）；选中单个文件时预览文本或图片；可拖动宽度。
- 状态栏：当前文件夹或所选的合计（“总计 N 个文件 (x, y 字节)”）、任务进度与取消、操作结果。
- 右键菜单：打开、用系统程序打开、解压所选、添加文件、重命名、删除、复制名称、全选。
- 压缩面板：工具栏“新建”或资源管理器右键“AirPack → 添加到压缩文件…”打开，可预填选中的文件/文件夹，选择格式（7z、zip、tar、tar.gz、tar.bz2、tar.xz、tar.zst、gz、bz2、xz、zst）、压缩算法（zip 支持 Deflate/存储，7z 支持 LZMA2/LZMA/存储）、压缩级别、字典大小、solid 块、线程数、密码与加密文件名，以及分卷大小（例如 `100m`，留空不分卷）。
- 键盘：Ctrl+O 打开、Ctrl+N 新建、Ctrl+E 解压、Ctrl+F 筛选、Ctrl+A 全选、Delete 删除、F2 重命名、Enter 打开、Backspace 或 Alt+↑ 上一级、Alt+←/→ 后退前进、Esc 清除筛选或选择。Ctrl+A、Delete、F2、Enter、Esc 作用于文件列表，需要列表有键盘焦点：用鼠标点过工具栏按钮或菜单后键盘回到列表；用键盘选择工具栏菜单项后，焦点按菜单惯例留在该按钮上；点过文件夹树后键盘留在树里。点一下列表即可。
- 双击文件夹进入；双击文件用系统默认程序打开。
- 内容加密而文件名可见的归档可以直接列出；读取或修改其中的条目之前，在状态栏点“输入密码”。
- 拖动解压：从列表行、预览区域或详细信息面板把所选条目拖到文件夹或其他程序，放到文件夹即解压到那里；拖动立即开始，目标程序请求文件时才在后台解压到临时文件夹，状态栏显示进度并可取消，大文件夹无需按住等待。Windows/macOS 可用，Linux 受 CPUI 限制不可用。
- 把文件拖进窗口可直接打开归档。
- 不能更新的归档（RAR、ISO、CAB、RPM、CPIO、gz/bz2/xz/zst、自解压归档、含重名条目的 zip）不提供添加、删除、改名。
- 安装外壳集成后，可从任意文件或文件夹右键的 “AirPack” 子菜单用 AirPack 打开、解压归档（归档文件），或添加到 7z/zip 归档、打开压缩面板（所有文件与文件夹）。Windows 11 的子菜单位于“显示更多选项”下；“解压到 \"文件夹名\"”会按压缩包名称生成目标文件夹。

## 安全模型

归档是不可信输入。本项目对每条都写了实现与测试：

1. **路径校验**：拒绝绝对路径、`..`、盘符、NUL；Windows 上另拒绝保留设备名、非法字符和以点/空格结尾的名字。
2. **不跟随链接**：Unix 上从目标根逐段 `openat` + `O_NOFOLLOW`；Windows 上逐段检查 reparse point。写入不可能被目录中的符号链接重定向到根之外。
3. **限额**：默认最多 100 万条目、声明总大小与写出总量各 1 TiB、压缩比上限 10000；超限立即中止。
4. **更新与覆盖不破坏原文件**：更新写同目录临时文件，重新打开核对条目集合，成功后才替换原文件；创建时若目标已存在，同样先写临时文件并列表校验。失败或取消删除临时文件。Windows 上用 `MoveFileExW` 替换，并先关闭所有源句柄。
5. **加密默认值**：7z 密钥拉伸设为 2^19（crate 默认是 2^8）；文件名加密由用户显式选择，未选择时显式关闭。
6. **口令**：只存在于内存与本次任务中，不写入磁盘、日志或配置（库内部会缓存派生密钥直到进程退出，因此不承诺“用后清零”）。

## 已知限制

- RAR、ISO、CAB、RPM、CPIO 只读；加密的 RAR 不读取，RPM 的 OpenPGP 签名不验证（`t` 会核对 RPM 头部与载荷摘要）。
- 不读取 delta RPM（`.drpm`）；内容与文件名不符的压缩流以内容为准。
- CPIO/RPM 与 tar 一样跳过符号链接、设备文件和 FIFO；硬链接会按文件内容还原为普通文件。
- `.ipa`/`.ipsw` 只做 ZIP 容器解包，不解析或解密其中的 DMG、APFS 与 FairPlay 加密的可执行文件。
- 7z 的 BCJ2 过滤器只能读；创建 7z 时可选 LZMA2、LZMA 或存储，没有 BCJ 等过滤器可选。
- zip 含重名条目时可以列出，但拒绝解压、测试与更新（库会合并同名条目，继续处理会丢数据）；界面对这样的归档不提供添加、删除、改名。
- 界面不提供外壳集成的设置；请使用 `airpack integrate`（或安装后自动调用它）。Windows 11 的右键菜单位于“显示更多选项”下的 “AirPack” 子菜单。
- 7z 更新时，未受影响的块原样复制；受影响的 solid 块需要解码重压。
- 分卷归档与自解压归档只读：要更新需先合并/取出内部归档。
- 自解压的存根本身就是 AirPack 的界面程序：解压目标固定为程序旁的文件夹，不支持自定义安装脚本或图标。
- 外壳集成的右键菜单中，压缩面板、添加到 7z/zip 归档可同时处理多个选中项；打开与解压归档命令处理选中的归档文件。

## 发布

发布由 `.github/workflows/release.yml` 完成。版本号采用日期形式 `v2026.1215.1`
（`v<年>.<月日>.<当日序号>`；月日部分不补零，例如 1 月 5 日为 `v2027.105.1`，保证 Cargo
版本号合法）。触发方式：

- 推送 `v*` 标签，例如 `git tag v2026.1215.1 && git push origin v2026.1215.1`；
- 在 Actions 页面手动运行 `Release`；版本留空时按 Asia/Shanghai 的当天日期自动取下一个序号
  （该模式只从 `main` 触发；如果上次运行已经创建了 tag，重跑时请显式填写原版本号）。

工作流在 Linux 与原生 Windows 上执行格式检查、Clippy 和测试，用 `scripts/set-version.ps1`
把版本写入 `Cargo.toml` 与 `Cargo.lock`，然后发布：

| 资产 | 说明 |
|---|---|
| `AirPack-<版本>-windows-x64-setup.exe` | Windows 每用户安装包（NSIS），安装后自动注册右键菜单 |
| `AirPack-<版本>-windows-x64.msi` | Windows MSI 安装包（WiX），安装后自动注册右键菜单 |
| `AirPack-<版本>-windows-x64-portable.zip` | Windows 便携版，也是 `self-update` 更新包 |
| `AirPack-<版本>-linux-x64.AppImage` | Linux AppImage |
| `AirPack-<版本>-linux-x64.deb` | Debian/Ubuntu 安装包 |
| `AirPack-<版本>-linux-x64.rpm` | Fedora/RHEL/openSUSE 安装包 |
| `airpack-<版本>-1-x86_64.pkg.tar.zst` | Arch Linux 安装包（稳定版本） |
| `AirPack-<版本>-linux-x64.zip` | Linux `self-update` 更新包 |
| `manifest.json` / `manifest-linux.json` | Windows / Linux 更新清单 |
| `SHA256SUMS` | 所有资产的 SHA-256 |

每个发布文件还附带 `<文件名>.sha256` 与 minisign 签名 `<文件名>.minisig`；签名的 trusted
comment 绑定文件名和版本。`airpack self-update` 会先核对 SHA-256 与签名，签名缺失或不匹配时
不会写入任何文件。发布前需要在 GitHub 仓库 Secrets 中配置 `MINISIGN_SECRET_KEY`（minisign 私钥文件全文，可用
`cargo run -p airpack-release -- keygen --secret-out <仓库外的路径>` 生成；对应公钥在
`crates/airpack-core/src/update.rs`），未配置时发布会在签名步骤失败。GitHub Release 同时附带
构建证明，可用 `gh attestation verify <文件> -R gemic644/AirPack` 核对来源。

便携 zip 根目录包含程序、`airpack.ico`、`LICENSE-MIT`、`LICENSE-APACHE` 与
`THIRD_PARTY_NOTICES.md`；各原生安装包还包含桌面项、图标和许可文件。更新清单地址：

```bash
airpack self-update check https://github.com/gemic644/AirPack/releases/latest/download/manifest.json
airpack self-update apply https://github.com/gemic644/AirPack/releases/latest/download/manifest.json -y
```

Linux 使用 `manifest-linux.json`。Windows 安装包（NSIS 与 MSI）都按当前用户安装到 `%LOCALAPPDATA%\Programs\AirPack`，注册当前用户的
“AirPack” 右键子菜单，子菜单出现在 Windows 11 的“显示更多选项”下，不需要管理员权限或导入证书；卸载时
自动清理集成。便携 zip 解压后
可直接运行，也可运行 `airpack install` 复制程序与 `airpack_shell.dll` 到
`%LOCALAPPDATA%\Programs\AirPack` 并注册集成；`airpack uninstall` 会移除安装目录和右键命令。
Linux 的 `.deb`、`.rpm`、Arch 包安装命令行与界面程序、桌面项和图标，`.AppImage` 可直接运行。
只想注册右键菜单或桌面集成时也可以直接运行 `airpack integrate`，用 `airpack unintegrate` 移除。

与 Arke 当前的做法一致，Windows 可执行文件不做 Authenticode 签名；首次运行可能触发
SmartScreen 提示，开启 Smart App Control 的 Windows 11 可能直接拦截，可通过 SHA-256、
minisign 签名和 GitHub 构建证明确认文件完整性。

手工校验 minisign 签名（公钥也可在 `crates/airpack-core/src/update.rs` 查看）：

```bash
minisign -Vm AirPack-2026.1215.1-windows-x64-portable.zip -P RWQ4+JqaQvnHSLfcXQziz+I8fjZqVFj5qH7RBtGKumenV8IQLzHlJD/l
```

## 持续集成

`.github/workflows/ci.yml` 在 GitHub Actions 上运行两个任务：

- Linux：格式检查、Clippy `-D warnings`、全部测试、发布构建，以及发布二进制的 7z/zip/tar.gz 往返、UTF-8 文件名和只读格式夹具冒烟测试。
- Windows（`windows-latest` 原生，不是 Wine）：同一套测试、发布构建，以及 7z/zip/tar.gz 往返、UTF-8 文件名、只读格式夹具；若 runner 提供系统 7-Zip，则额外验证双向互操作。

像素快照比对在 CI 中跳过（参考图依赖录制机器的字体与时区：修改时间按本机时区显示），其余断言照常执行；本地运行 `scripts/check.sh` 仍会比对快照，该脚本把时区固定为 `Asia/Shanghai`（可用 `AIRPACK_TZ` 覆盖），因为参考图是在这个时区录制的。环境变量 `AIRPACK_SKIP_SNAPSHOTS` 为 `1` 或 `true` 时跳过比对。

## 测试

```bash
cargo test --workspace
```

Windows 版可在 Linux 上用 Wine 运行同一套测试（`.cargo/config.toml` 已把 Wine 配成测试运行器）；CI 在原生 Windows 上运行：

```bash
cargo test --workspace --target x86_64-pc-windows-gnu
```

CPUI 在 Windows 上用微软雅黑和宋体绘制中文；Wine 里没有这两种字体时，Windows 参考图中的中文显示为方框，旧图同样如此。

测试覆盖：

- 每种格式的创建、列表、测试、解压与字节级比对；
- zip/7z 加密与错误口令；
- 更新：添加、重命名、删除、空文件保留、错误口令不改动原文件；
- 恶意路径、限额、取消；
- RAR 只读（使用 libarchive 的公开测试样本，见 `tests/fixtures/NOTICE.md`）；
- RPM v4 与 RPM 6（stripped cpio）的列表、校验、解压与硬链接；CPIO 的 newc/crc、odc、新老字节序二进制、压缩与 initramfs 拼接，以及 `.ipa`/`.ipsw` 的 ZIP 解包；
- 界面离屏渲染与参考截图（Linux 与 Windows 各一套）。

工程检查：

```bash
scripts/check.sh
```

## 结构

```
crates/
  airpack-core/   归档引擎：格式后端、安全层、任务与进度、原子更新
  airpack-cli/    命令行（airpack）
  airpack-app/    CPUI 桌面界面（airpack-app）
  airpack-shell/  Windows 经典右键菜单 Shell 扩展（IExplorerCommand）
  airpack-release/ 发布签名与校验工具（minisign）
release/          各平台安装包脚本与模板（Linux AppImage/deb/rpm/Arch，Windows NSIS/MSI）
docs/
  research-and-plan.md   立项调研与规划
```

引擎不依赖 CPUI；界面只是它的一个客户端。

## 许可

MIT OR Apache-2.0。第三方组件与测试样本的许可见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
