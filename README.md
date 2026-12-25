# MeshMate（模助）

> **All-in-One 3D Model Viewer, Ultra-Fast White-Model Decimator, LAN Distributed Renderer & Blender-to-FBX Material Migration Studio**
>
> 一体化 **3D 模型查看 / 极速白模精简 / 局域网联机与模板渲染 / 材质节点迁移转 FBX 套件** 桌面工作台（基于 Tauri 2 + Rust + WebGL2 + Blender）。

---

## 核心模块 · Core Modules

### 1. 3D 查看（3D Viewer）
- **Blender 风格交互与 3D 控制器**：中键旋转、`Shift+中键` 平移、`Ctrl+中键`/滚轮缩放、`Alt+中键` 吸附正交视图（含 Auto-Perspective）；完整支持移动 / 旋转 / 缩放 / 综合变换 Gizmo 与 `[↺ 归零]`。
- **`Shift + 点击` 多选与合并尺寸**：支持在 3D 视口或图层列表按 `Shift` 连续加减选多个模型，N 面板与状态栏实时展示多选合并包围盒尺寸，并可一键「合并集合」或「解散集合」。
- **出模与全操作撤回**：支持可见模型一键出模与多格式保存；内置 **80 步全局 `Ctrl+Z` 撤回 / `Ctrl+Y` 重做**（带安全 GPU/Rust 资产延迟回收）。
- **极速联动**：工具栏一键跳转「精简」、「灰模极速出图」或「发送到渲染页面」。

### 2. 极速白模精简（White-Model Decimation）
- **Rust Binary STL QEM 极速引擎**：纯白模清洗与高精度减面，毫秒级吞吐；支持合并/分件策略、单模型独立目标文件大小与最小面数保护。
- **零摩擦工作流**：支持拖入自动精简，内置 `blender-launcher.exe` 无黑框快速预览。

### 3. 局域网联机与模板渲染（LAN Distributed & Template Rendering）
- **非 `.blend` 模板自动构图**：直接拖入 STL / OBJ / GLB / FBX / 3MF / PLY / USD / ABC，内存中自动沿用最新版 `startup.blend` 模板居中并等比缩放构图（绝不改动原文件）。
- **智能动态帧数与 10 帧大图拼合**：自动读取工程真实起止帧并支持自由调整；10 帧模式自动使用 Rust 并行统一主体紧裁并拼合 `9177×5162` 展示图（保留 6% 舒适呼吸边距）。
- **三模式渲染与局域网算力分发**：支持「原工程材质渲染」「灰模 · 原相机极速 (Workbench)」「灰模 · 3D 查看器直出 (WebGL2)」；自动发现同局域网算力节点，支持 PIN 校验与共享盘零拷贝直连。

### 4. 材质节点迁移转 FBX 套件（Material Node Migration → FBX Kit）
- **智能保留 `原理化 BSDF`**：自动识别 `.blend` 中前置自定义材质节点组，将基础色 / 粗糙度 / 法向数值与上游贴图链（自动补全法线贴图节点）迁移直连至 `原理化 BSDF` 并移除旧节点组，同时应用可见修改器（绝不修改源 `.blend`）。
- **先预览再打包导出**：先通过 Blender EEVEE 快速生成 `1024×1024` 材质预览图与迁移明细，确认后一键打包 `<文件名>_FBX/`（含内嵌贴图 `.fbx`、打包内嵌 `.blend` 与 `textures/` 全量贴图）。

---

## 安装与在线更新 · Installation & Auto-Update

### GitHub Releases 一键安装
1. 打开仓库的 **[Releases](https://github.com/iziheng01-oss/MeshMate/releases)** 页面（`iziheng01-oss/MeshMate`），下载最新的 Windows 安装包 `MeshMate_<version>_x64-setup.exe`。
2. 双击运行 NSIS 安装向导，按提示完成安装（支持覆盖升级，旧版 `MeshLite` 配置会自动无缝迁移至 `%APPDATA%\MeshMate\settings.json`）。

### 软件内置在线更新
- **自动检测**：每次启动时静默异步查询 GitHub Releases 最新版本；检测到新版本后，顶栏右侧会自动亮出 **`⬆ 发现新版 vX.Y.Z`** 胶囊提示。
- **一键更新**：点击更新胶囊或进入「设置 → 常规 → 在线更新 → 检查更新」，查看新版更新日志后点击 **「立即下载并更新」**，软件会自动校验 GitHub 官方域名白名单、下载安装包至 `%TEMP%\MeshMate_updates\`、校验文件完整性并自动拉起新版安装程序。

---

## 命令行模式 · CLI Modes (Single Binary, Three Modes)

`mesh-mate.exe` 采用单文件三模设计，除默认图形界面外，还支持以下无界面运行模式：

### 1. MCP Server 模式（`--mcp`）
通过标准输入输出（Stdio）暴露 MCP（Model Context Protocol）工具，可直接接入各类 AI IDE / Agent 客户端：

```json
{
  "mcpServers": {
    "meshmate": {
      "command": "C:\\Program Files\\MeshMate\\mesh-mate.exe",
      "args": ["--mcp"]
    }
  }
}
```

### 2. 局域网无界面渲染节点（`--render-node`）
在渲染机或空闲算力主机上无界面启动守护进程，自动加入局域网渲染池（UDP 广播端口 `45821`，默认 TCP 端口 `45822`）：

```powershell
# 基础启动（自动监听默认端口 45822）
mesh-mate.exe --render-node

# 指定连接 PIN 码与自定义 TCP 端口
mesh-mate.exe --render-node --pin 2026 --port 45822
```

---

## 本地开发与发布 · Development & Release

### 环境要求（Prerequisites）
- Windows 10/11 (x64)
- Node.js 20+ & npm
- Rust stable toolchain (`rustup`, MSVC build tools)
- Blender（用于预览、模板渲染与材质迁移）

### 常用命令
```powershell
# 安装前端依赖
npm install

# 开发模式启动
npm run tauri -- dev

# 运行 Rust 单元测试
cargo test --manifest-path src-tauri/Cargo.toml --release --lib

# 构建 Windows NSIS 安装包
npm run tauri -- build --bundles nsis
```

### 自动发布（GitHub Actions & 本地脚本）
- **CI 自动构建发布**：推送 `v*` 标签（如 `git tag v5.1.0 && git push origin v5.1.0`）将触发 `.github/workflows/release.yml` 在 `windows-latest` 上自动编译 NSIS 安装包并发布到 GitHub Release。
- **本机一键发布**：借助已登录的 `gh` CLI 运行发布脚本（默认发布至 `iziheng01-oss/MeshMate`）：
  ```powershell
  .\scripts\publish-release.ps1 -Version 5.1.0 -Notes "MeshMate v5.1.0 正式发布"
  ```
