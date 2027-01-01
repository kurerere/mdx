# mdx

基于 Rust 与 [Rune](https://github.com/anomalyco/rune) 构建的轻量级原生 Markdown 编辑器与阅读器，支持 Windows、macOS 与 Linux。

## 主要特性

- **双模式编辑与预览**：支持所见即所得的块级预览编辑与纯文本源码模式一键切换，两者实时保持同一份文档状态。
- **完整 GFM 与扩展块支持**：
  - 标题、嵌套有序/无序列表、任务列表（支持直接勾选）、引用块、GFM Alerts、分割线、脚注与内联 `[TOC]`，支持标题与列表折叠
  - 代码块语法高亮与语言搜索切换，超长代码自动折叠/展开
  - 表格行内编辑、列宽锁定、行列增删与对齐方式设置，支持单元格子区域选区与复制
  - 原生 Mermaid 图表渲染、LaTeX 行内/块级数学公式与 YAML Frontmatter 编辑预览
- **流畅编辑体验**：
  - `/` 块命令菜单与 Markdown 快捷输入规则（`# `、`- `、`1. `、`[] `、`> `、`` ``` ``）
  - 选中文本弹出浮动格式栏（粗体、斜体、删除线、行内代码、链接）与段落转换菜单
  - 左侧手柄支持块操作菜单与拖拽排序；支持页内查找与替换（含正则）
  - 跨块选区选择，复制时同时写入 Markdown 与语义化 HTML 富文本，支持剪贴板图片粘贴与拖放 `.md` / 图片文件
- **多标签、多窗口与文档导航**：
  - 支持多标签页新建、拖拽排序、多窗口与跨窗口标签拖拽、右键菜单批量关闭与未保存更改确认弹窗
  - 左侧可拖拽调整宽度的章节大纲抽屉与悬浮大纲缩略图（支持悬停预览与点击跳转）
  - 快捷切换器与命令面板，支持快速切换已打开标签页、最近文件与常用命令
  - 右侧悬浮栏提供预览/源码切换、查找、保存、刷新与「更多操作」菜单（收纳导出 HTML、导出 PDF、打印、复制为 HTML 与复制为 Markdown）
  - 针对大文档提供虚拟化列表、LRU 块缓存按需解析、定时自动保存、崩溃恢复与外部文件变更冲突 Diff 对比
- **个性化设置与系统集成**：
  - 6 套主题预设（浅色 / 深色 / 护眼纸色 / Nord 深蓝 / Solarized 浅色 / Solarized 深色 / 跟随系统），支持简体中文与 English 界面
  - 内置 `Inter` 与 `Geist Mono` 字体，中文自动回退系统字体并支持选择系统已安装字体、调整字体大小 / 正文宽度 / 行高，以及专注模式与打字机模式
  - 支持自定义导出 CSS、自定义图片附件存放目录，以及自动持久化外观设置、窗口状态、大纲宽度与最近文件
  - 支持在设置中将 `mdx` 注册为默认 `.md` 编辑器（Windows / macOS `.app` / Linux），支持命令行传参打开文件
  - 内置 GitHub Releases 更新检查、SHA-256 校验、一键下载重启更新与升级后 Changelog 提示

## 下载与安装

前往 [GitHub Releases](https://github.com/kurerere/mdx/releases) 下载对应平台的预编译发布包（每个发布版本同时附带 `SHA256SUMS.txt` 与 GitHub Artifact Attestations 构建溯源签名）：

| 平台 | 发布包 |
| :--- | :--- |
| Windows (`x86_64`) | `mdx-v0.5.0-windows-x86_64-setup.exe`（安装版，推荐） / `mdx-v0.5.0-windows-x86_64.zip`（便携版） |
| macOS (`Apple Silicon`) | `mdx-v0.5.0-macos-aarch64.dmg`（或含 `mdx.app` 的 `.tar.gz`） |
| macOS (`Intel`) | `mdx-v0.5.0-macos-x86_64.dmg`（或含 `mdx.app` 的 `.tar.gz`） |
| Linux (`x86_64`) | `mdx-v0.5.0-linux-x86_64.tar.gz` |

Windows 安装版默认以当前用户身份免 UAC 安装，并支持切换全体用户安装、创建桌面快捷方式、注册 `.md`/`.markdown` 文件关联、添加资源管理器右键菜单及加入 `PATH`；macOS 用户打开 `.dmg` 后将 `mdx.app` 拖入 `Applications` 即可；Windows 便携版 / Linux 解压后可直接运行，也可通过命令行传入 Markdown 文件路径启动：

```bash
mdx README.md
```

如需设为系统默认 `.md` 打开方式，可点击窗口左下角设置图标，进入 **通用 -> 默认 .md 编辑器** 进行配置（macOS 需从 `mdx.app` 启动）。

## 安全校验与首次运行

- **GitHub 构建溯源验证（Sigstore）**：安装 [GitHub CLI](https://cli.github.com/) 后，可通过以下命令验证任意发布包确实由本仓库 CI 构建产出且未被篡改：

```bash
gh attestation verify <下载的文件> -R kurerere/mdx
```

- **SHA-256 校验**：所有发布包均在 `SHA256SUMS.txt` 中附带摘要，应用内自动更新器也会在安装前自动校验。
- **首次运行拦截说明**：当前发布版本暂未配置 Apple Developer ID 公证与 Windows Authenticode 商业代码签名：
  - **macOS**：首次打开如提示“无法验证开发者”或应用已损坏，可在 **系统设置 -> 隐私与安全性** 允许运行，或在终端执行：

```bash
xattr -d com.apple.quarantine /Applications/mdx.app
```

  - **Windows**：首次打开如弹出 SmartScreen 提示，点击“更多信息 -> 仍要运行”即可。

## 常用快捷键

以下以 Windows / Linux 的 `Ctrl` 为例，macOS 请对应替换为 `Cmd`（`Ctrl + Tab` 切换标签页除外）：

| 快捷键 | 功能 |
| :--- | :--- |
| `Ctrl/Cmd + P` | 快速切换标签页与最近文件 |
| `Ctrl/Cmd + Shift + P` | 打开命令面板 |
| `Ctrl/Cmd + O` | 打开文件 |
| `Ctrl/Cmd + N` | 新建空白文档 |
| `Ctrl/Cmd + T` | 新建空标签页 |
| `Ctrl/Cmd + W` | 关闭当前标签页 |
| `Ctrl/Cmd + S` | 保存文档 |
| `Ctrl/Cmd + Shift + S` | 另存为 |
| `Ctrl/Cmd + Shift + E` / `Ctrl/Cmd + Alt + P` | 导出 HTML / 导出 PDF |
| `Ctrl/Cmd + Shift + Alt + P` | 打印当前文档 |
| `Ctrl/Cmd + Shift + C` / `Ctrl/Cmd + Alt + C` | 复制为 HTML / 复制为 Markdown |
| `Ctrl/Cmd + /` | 切换预览 / 源码模式 |
| `Ctrl/Cmd + Shift + B` | 展开 / 收起左侧大纲抽屉 |
| `F8` / `F9` | 切换专注模式 / 打字机模式 |
| `Ctrl/Cmd + Alt + [` | 折叠 / 展开当前区块（预览模式） |
| `Ctrl/Cmd + Shift + Alt + [` / `Ctrl/Cmd + Shift + Alt + ]` | 全部折叠 / 全部展开（预览模式） |
| `Ctrl/Cmd + =` / `Ctrl/Cmd + -` / `Ctrl/Cmd + 0` | 放大 / 缩小 / 重置界面缩放 |
| `Ctrl/Cmd + F` | 查找文本 |
| `Ctrl/Cmd + H` | 查找并替换 |
| `Ctrl/Cmd + G` / `Ctrl/Cmd + Shift + G`（或 `F3` / `Shift + F3`） | 跳转到下一个 / 上一个匹配项 |
| `Ctrl/Cmd + R` | 从磁盘刷新重新加载文档 |
| `Ctrl/Cmd + ,` | 打开 / 关闭设置（可在 **设置 -> 快捷键** 中自定义以上快捷键） |
| `Ctrl + Tab` / `Ctrl + Shift + Tab` | 下一个 / 上一个标签页 |
| `Ctrl/Cmd + 1..8` / `Ctrl/Cmd + 9` | 切换到第 1..8 个标签页 / 最后一个标签页 |
| `Ctrl/Cmd + A` | 全选（支持块内、表格与跨块全选） |
| `Ctrl/Cmd + C` / `Ctrl/Cmd + X` | 复制 / 剪切选中内容 |
| `Ctrl/Cmd + B` | 粗体 |
| `Ctrl/Cmd + I` | 斜体 |
| `Ctrl/Cmd + E` 或 `` Ctrl/Cmd + ` `` | 行内代码 |
| `Ctrl/Cmd + Shift + X` | 删除线 |
| `Ctrl/Cmd + K` | 编辑区聚焦时插入 / 编辑链接；未聚焦编辑区时打开快速切换器 |

## 从源码构建与验证

项目通过 [rust-toolchain.toml](rust-toolchain.toml) 固定使用 Rust `1.99.1`。

在 **Linux** 上构建前需先安装图形与窗口系统依赖：

```bash
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  cmake libvulkan1 libxkbcommon-dev libwayland-dev pkg-config
```

运行、构建与完整测试验证命令：

```bash
# 运行应用
cargo run

# 构建发布版
cargo build --release --locked

# 代码格式、静态检查与测试
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
```

可选：安装 [pre-commit](https://pre-commit.com/) Git 钩子，在本地提交前自动检查 Rust 格式、Clippy、YAML 语法、Shell 脚本与基础文件规范（Linux / macOS / Windows 均支持）：

```bash
# 安装 pre-commit（三平台通用，任选其一）
# pipx install pre-commit / uv tool install pre-commit / pip install --user pre-commit
# macOS 也可使用：brew install pre-commit

# 注册本地 pre-commit 钩子
pre-commit install

# 手动对全仓库执行所有检查
pre-commit run --all-files
```

在 **Windows** 上本地打包便携版 `.zip` 与安装版 `-setup.exe`（需提前安装 [Inno Setup 6](https://jrsoftware.org/isinfo.php)）：

```powershell
cargo build --release --locked
pwsh -NoProfile -File tools/package-windows.ps1
```

## 许可证

本项目基于 [MIT License](Cargo.toml) 开源。
