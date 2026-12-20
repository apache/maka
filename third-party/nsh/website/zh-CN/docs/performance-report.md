---
title: 性能报告
description: NSH 应用的实测数据：NSH 基线中的提交与帧开销，与原生 AppKit 窗口对比的启动、内存和体积，macOS 与 Linux 的引擎基准，gallery 在 Linux、macOS、Windows 和 iOS 上逐页的帧率、CPU 和内存，以及它在 Android 上的帧、启动时间和内存，并附复现方法。
order: 60
group: tools
---

# 性能报告

NSH 应用的实测开销。NSH 如何保持高速、如何测量你自己的应用，见[性能](./performance.md)。
NSH 与其他 GUI 框架（Slint、Qt、Flutter、Tauri 及各 Rust GUI 框架）用同一个应用、在真实输入下的对比，见 [GUI Bench](https://huacnlee.github.io/gui-bench/)。

## 基线

来自 NSH 自己的基线（除特别注明外均为 Apple silicon）：

| 场景 | 数据 |
|---|---|
| 计数器应用，无界面（debug） | 首帧 ~0.5–0.65 ms（58 ops / 49 mount items）；一次点击 ~0.15 ms |
| 计数器应用，Mac Catalyst（release） | 首帧 ~1.05–1.15 ms（其中约 0.7 ms 用于首次用 CoreText 布局 10 段文本）；一次点击 ~0.12 ms |
| Gallery 照片列表，无界面（debug） | 首帧 653 ops / 224 nodes，~2.7 ms |
| 滚动照片列表，Catalyst（release） | 慢速滚动时重新绑定一行 ~0.4 ms；快速甩动时一整屏约 32 行 0.9–1.6 ms |
| 滚动照片列表，Android 模拟器（arm64，release） | 重新绑定一行 ~0.3–0.4 ms（JS ~60 µs） |
| 引擎启动（release） | ~75–155 µs；全局 API（`fetch`、`URL` 等）在首次使用前没有任何开销，首次使用后 ~90 µs |
| 热重载 | 从保存文件到新版本运行 ~120 ms；应用更新 0.2–0.5 ms |

## 和原生窗口比：启动、内存与 CPU

这一节看 NSH 应用和直接用 AppKit 写的窗口差多少。测量机器是 Mac mini（Apple M6，12 核，32 GB，屏幕锁定），NSH 0.8.1：
`v0.8.1` 标签里的 `examples/counter` 用 `nsh build --release` 构建，由发布版的预编译运行时加载。对照组是只用 Swift 和 AppKit 写的计数器窗口。

*窗口上屏*指从启动进程到它的第一个窗口出现在屏幕上，文件已在磁盘缓存里。*Footprint* 是 macOS 记在进程名下的内存，也就是活动监视器里显示的数字。

<div class="data-table">

| 指标 | NSH 计数器，完整运行时 | NSH 计数器，只含 `js` 和 `svg` 的运行时 | AppKit 窗口（对照） |
|---|---|---|---|
| 窗口上屏 | 146–165 ms | — | 132–139 ms |
| 可执行文件新副本的第一次启动 | 0.63–0.91 s | — | 0.34–0.68 s |
| 空闲时 Footprint | 26.4–26.5 MB | — | 18.7–18.8 MB |
| 空闲时常驻内存（RSS） | 108 MB | — | 80 MB |
| 空闲时 CPU | 0% | — | 0% |
| 可执行文件（strip 后） | 43.7 MB | — | 0.06 MB |

</div>

每项启动六次；每个进程的第一次启动（NSH 772 ms，AppKit 624 ms）要从磁盘读文件，不计入。*新副本的第一次启动*在三次启动前各把可执行文件复制成一个新文件，让 macOS 把它当新文件校验。只含 `js` 和 `svg` 的运行时没有为 0.8.1 重新构建；在 MacBook Air（Apple M3）上用 2026-12-01 的 nightly 时，它 178–217 ms 上屏、占 22–23 MB、大小 25.4 MB，当时完整运行时是 180–193 ms、23–24 MB、54.6 MB。

- **启动**：NSH 应用比 AppKit 窗口晚 10–30 ms 上屏。约 100 ms 花在 AppKit 自己身上：`NSApplication`、菜单和窗口。
  NSH 自己的工作约占 5 ms：执行应用字节码约 0.5 ms，无界面下首次 commit 约 1 ms，其余是文字排版和创建视图。
- **新副本的第一次启动**：新的可执行文件第一次运行时（比如刚下载后），macOS 要校验它。文件越大，这一步越久。
- **内存**：0.8.1 空闲时 NSH 应用比 AppKit 窗口多约 8 MB（MacBook Air 上 2026-12-01 的 nightly 是 4–5 MB）。
- **CPU**：应用空闲时不画帧，也不运行 JS。
- **体积**：完整运行时带上了所有模块，供不打包直接运行的应用使用。`nsh package` 只编译应用用到的模块，打包后的应用更小，见 [macOS 的应用体积](#应用体积-1)。

## 引擎基准：macOS 与 Linux

`examples/bench` 里的同一组基准，在两台机器上用 release 构建运行：

- **macOS**：Mac mini（Apple M6，12 核，32 GB），用 NSH 0.8.1 重测（发布版 `nsh` 及其预编译运行时、`v0.8.1` 的示例），每项跑三次。测量时屏幕锁定，显示刷新约 39–46 Hz。
- **Linux**：台式机（Intel Core Ultra 7 270K Plus，24 线程，Hyprland、Wayland），4K 显示器，60 Hz。无界面一列用 NSH 0.8.1
  重测（发布版 `nsh` 和 `v0.8.1` 的示例），每项跑三次。

### 无界面

`nsh test --trace` 不开窗口，测的是引擎、响应式图和布局，这部分代码各平台共用。一次 *commit* 提交一轮 JS 的改动；一个 *mount item* 是发给平台视图的一项改动。

<div class="data-table">

| 基准 | 测什么 | macOS | Linux |
|---|---|---|---|
| 计数器（`examples/counter`） | 首次 commit | 0.07 ms（50 个 mount item） | 0.12–0.13 ms |
| | 点击一次 | 0.04–0.10 ms | 0.02–0.07 ms |
| `RichEditor`，1,000 段 | 首次 commit | 2.1–2.4 ms（1,658 个 mount item） | 4.2–5.6 ms |
| | 编辑一次，整轮 | 0.15–0.31 ms | 0.09–0.13 ms |
| `RichEditorNodeViews`，300 个行内节点视图 | 编辑一次，整轮 | 1.0–2.1 ms（305 个 mount item） | 1.2–1.4 ms |
| `RichEditorLongDocument`，5,000 行 | 首次 commit | 9.1–9.3 ms | 19.1–21.4 ms |
| `MarkdownDefinitions`，40 KB 文档 | 首次 commit | 25.9–27.1 ms | 53.8–57.9 ms |
| | 替换一次 | 0.69–1.8 ms | 0.40–0.67 ms |
| `TextViewStream` | 首次 commit | 7.2 ms | 17.1–17.6 ms |
| | 流入一段 | 0.19–0.95 ms | 0.19–0.29 ms |
| `link-hints`，2,000 个链接（21,008 个节点） | 首次 commit | 43.2–44.4 ms | 84.9–86.2 ms |
| | 更新一次 | 0.02–0.03 ms | 0.05–0.11 ms |
| `Inputs`，10,000 项的 `Select` | 在搜索框输入一个字符 | 0.30–0.64 ms | 0.54–0.94 ms |
| `data-table`，100,000 行 × 20 列 | 首次 commit | 2.9–3.1 ms | 8.8–9.1 ms |
| | 滚动一步 | 0.09–0.12 ms | 0.13–0.21 ms |

</div>

`MarkdownDefinitions` 的替换现在只读改动附近的块和文档里的定义（[#3833](https://github.com/longbridge/nsh/pull/3833)）。macOS 上从 6.7–8.5 ms 降到 0.55–1.4 ms；连续六次替换里第一次是 5.0–5.8 ms（之前 26–32 ms）。两列都来自 0.8.1，已包含这项改动；macOS 上 0.8.1 的第一次替换是 4.3–4.4 ms，其余五次 0.69–1.8 ms。

`RichEditor` 编辑一次现在只遍历改动到的顶层块，在行内节点视图前面编辑也会保留这些视图、不再重建（[#3826](https://github.com/longbridge/nsh/pull/3826)）。与 `c1e362b` 在同一台机器上对比，取连续八次编辑的后四次：`RichEditor` 每轮从 0.71–0.92 ms 降到 0.39–0.65 ms；`RichEditorNodeViews` 从 2,105 个 mount item、每轮 1.8–2.5 ms 降到 305 个、1.3–2.4 ms（单看 commit 从 1.3–1.9 ms 降到 0.69–1.1 ms）。首次 commit 方面，`RichEditor` 从 4.6–4.7 ms 降到 2.5–3.9 ms，`RichEditorLongDocument` 从 17.1–17.6 ms 降到 11.8–12.0 ms。两列都来自 0.8.1，已包含这项改动。

Linux 机器上的首次 commit 慢 70–210%。两边跑的是同一份代码，差别来自这台 x86_64 的单核速度低于 Apple silicon。点击、编辑、更新这类单步操作，两台机器互有快慢，差距在三倍以内。

与此前的 macOS 一列（同一台 Mac mini 上 2026-12-01 的 nightly 和那一周的 `main` 构建）相比，0.8.1 大多数行更快或持平。有三行变慢：`link-hints` 的首次 commit（40.0 → 43.2–44.4 ms）、`MarkdownDefinitions` 替换一次（0.55–1.4 → 0.69–1.8 ms）和 `TextViewStream` 流入一段（0.16–0.29 → 0.19–0.95 ms）。流入一段取 40 段的 p5–p95：最初几段要 1.9–2.4 ms，二十段以后稳定在约 0.2 ms。单步取八次里的后四次（计数器、`RichEditor`、`RichEditorNodeViews`、`link-hints`）、六次替换里的后五次、两次按键，以及全部滚动步和流入段的 p5–p95。计数器的点击和 `link-hints` 的更新只取 commit，其余单步取整轮耗时。

### 真实窗口

`examples/bench/jank/jank.py` 会打开真实窗口，跑动画、滚动，并读取每一帧。每项跑三次：

<div class="data-table">

| 场景 | macOS | Linux |
|---|---|---|
| 动画，帧 p95 / 最大 | 0.17 / 0.24 ms | 1.54 / 1.89 ms |
| 滚动 10,000 行的 `List`，帧 p95 / 最大 | 1.26 / 2.44 ms | 2.11 / 2.83 ms |
| 从测试开始到首屏 | 580 ms（568–1,322 ms） | 559 ms |

</div>

macOS 上显示刷新为 39–46 Hz（屏幕锁定），两个场景都没有超过一次刷新的帧。三次启动里第一次 1,322 ms，是刚解压的宿主第一次运行；表中取中位数。*从测试开始到首屏*包括启动测试宿主和打包应用，不是用户感受到的启动时间。用户看到的启动时间见上一节。

在真实窗口里滚动 `examples/bench/data-table`（`nsh test --target macos --fps`、`--target linux`），100,000 行、20 列：

<div class="data-table">

| 指标 | macOS | Linux |
|---|---|---|
| 帧 p95 | 2.7–4.4 ms（第一秒 6.4–7.3 ms） | 2.0–2.6 ms |
| 超过 8.3 ms 的帧 | 三次里有一次在第一秒内出现 1 帧 | 没有 |
| CPU | 17–24% | 13–18% |
| 每个滚轮事件的 commit 数 | 2（2026-12-01 的 nightly，未重测） | 2 |

</div>

macOS 上在主线程外绘制的文字，现在复用同尺寸的 surface，不再给每个回收的单元格新建一个（[#3829](https://github.com/longbridge/nsh/pull/3829)）。用这项改动之前的 nightly，帧 p95 是 5.8–6.5 ms，CPU 40–50%。macOS 一列是 0.8.1 在锁屏下每秒 24–34 帧的数据；显示刷新更快时帧数更多，CPU 也会更高。

在 macOS 上来回滚动两分钟（2026-12-01 的 nightly）：前 45 秒进程从 65 MB 涨到约 90 MB，这是字形、文字和图层缓存在填充；之后 75 秒只再涨 1.7 MB。用 0.8.1 时，测试滚动的 11 秒里进程从 65 MB 涨到 128 MB，最后 4 秒基本不变。JS 堆始终是 0.6 MB，表格始终保持 1,014 个节点。

复现：

```sh
echo 'for (let i = 0; i < 8; i++) await app.press("+1");' | nsh test examples/counter/App.tsx --trace
echo 'for (let i = 0; i < 8; i++) await app.press("id:edit");' | nsh test examples/bench/RichEditor.tsx --trace
echo 'for (let i = 0; i < 8; i++) await app.press("id:edit");' | nsh test examples/bench/RichEditorNodeViews.tsx --trace
nsh test examples/bench/RichEditorLongDocument.tsx --trace
echo 'await app.wait(100); for (let i = 0; i < 6; i++) await app.press("id:replace"); await app.wait(100);' | nsh test examples/bench/MarkdownDefinitions.tsx --trace
nsh test examples/bench/data-table/scroll.test.tsx --trace
nsh test examples/bench/data-table/scroll.test.tsx --target macos --fps -v
python3 examples/bench/jank/jank.py
```

## Linux（GTK 4）

测量环境：Linux 桌面（x86_64，24 线程，NVIDIA GPU），release 构建，gallery 运行在 120 Hz 显示器上一个 1896 × 1030 的窗口里，
所有读数都由 `examples/gallery/tools/perf.py` 自动采集（`nsh test --target linux --fps`，每秒一行；CPU 指整个进程，以单核的百分比计）。
*帧 p95* 是主线程绘制一帧所用时间的第 95 百分位：低于 8.3 ms，一帧就能放进 120 Hz 的一次刷新。

### 动画演示

<div class="data-table">

| 演示 | FPS | 帧 p95 | CPU |
|---|---|---|---|
| Stocks：22 条实时走势线、分时图、盘口、逐笔成交 | 117–120 | 5–6 ms | 25–29%（1200 × 800）、28–32%（1896 × 1030） |
| Stocks，窗口铺满 4K 144 Hz 显示器（1.6 倍缩放） | 143–145 | 4.1–4.4 ms | 26–29% |
| Canvas：仪表盘、时钟、点阵 | 120 | 2.6–4.4 ms | 5–10% |
| Animations：三个原生循环、弹簧、序列 | 120 | 2.0 ms | 12–13% |

</div>

### 每个页面

gallery 的每个页面，分别在刚打开时和测试滚动它时测量，窗口 1200 × 800，显示器 144 Hz（同一台机器）。NSH 只在屏幕上有内容变化时才绘制一帧，
所以这里的 *FPS* 是画面在动时的帧率：按相邻两帧间隔的中位数计算（`perf.py` 的 `moving`）；等于显示器的 144 时，动画或滚动的每一帧都紧接着上一次刷新。
*超过一次刷新* 是耗时超过一次刷新（6.9 ms）的帧所占的比例。Images 页的 GIF 和 WebP 按它们自己的帧率播放（这里约 50 FPS），视频也一样。Physics、Overlays 和 Menus 页面很短：在 1200 × 800 下滚动几帧就到底了，所以它们在 900 × 500 的窗口里测量，那里有足够的内容可以滚动。

<div class="data-table">

| 页面 | 帧的来源 | FPS | 帧 p95 | 超过一次刷新 | CPU |
|---|---|---|---|---|---|
| Stocks | 实时数据、原生循环 | 144 | 4.1 ms | 0% | 26% |
| Stocks，滚动 | 实时数据、滚动 | 144 | 4.1 ms | 0% | 25% |
| Photos，滚动 | 滚动 | 144 | 2.8 ms | 2% | 9% |
| Lists，滚动 | 滚动 | 143 | 1.7 ms | 0% | 7% |
| Scrolling，滚动 | 滚动 | 144 | 1.6 ms | 1% | 4% |
| Navigation，滚动 | 滚动 | 143 | 1.7 ms | 0% | 2% |
| Form，滚动 | 滚动 | 144 | 1.3 ms | 0% | 4% |
| Resizable，滚动 | 滚动 | 143 | 0.6 ms | 0% | 1% |
| Dock，滚动 | 滚动 | 142 | 0.5 ms | 1% | 1% |
| Gestures | 弹簧、脉动的圆环 | 144 | 1.6 ms | 0% | 1–5% |
| Physics，滚动 | 滚动（900 × 500 窗口） | 144 | 1.6 ms | 1% | 1% |
| Animations | 原生循环 | 144 | 2.6 ms | 0–1% | 5% |
| Canvas，滚动 | 滚动、原生循环 | 144 | 4.2 ms | 0% | 1–4% |
| Styles，滚动 | 滚动 | 144 | 2.3 ms | 2% | 3% |
| Tailwind | `animate-*` 工具类 | 144 | 1.7 ms | 0% | 3–8% |
| Text，滚动 | 滚动 | 144 | 1.9 ms | 0% | 4% |
| Text View，滚动 | 滚动 | 141 | 1.8 ms | 2% | 7% |
| Images，滚动 | 滚动、GIF 和 WebP 的帧 | 143 | 2.9 ms | 2% | 8% |
| Components，滚动 | 滚动 | 144 | 1.4 ms | 0% | 3% |
| Overlays，滚动 | 滚动（900 × 500 窗口） | 144 | 1.7 ms | 0% | 2% |
| Menus，滚动 | 滚动（900 × 500 窗口） | 144 | 1.9 ms | 0% | 2% |
| Controls | 过渡动画 | 144 | 0.9 ms | 0% | 1–4% |
| Web and video | 视频帧、网页 | 135–142 | 1.0 ms | 0% | 7–8% |

</div>

### 内存

窗口调整到 480 × 640 点之后第 8 秒的静止内存：release 构建，在下面调查所用的机器上测量（Intel i7-13700KF、
NVIDIA RTX 3060 Ti、GTK 4.24.1、Wayland 1.6×），三个应用在同一批次里依次运行，单位 **MiB**。*私有脏页*（Private dirty）是进程
写过且独占的内存，最接近 macOS 的 footprint 和 Windows 的私有工作集；*USS* 再加上私有的干净页，主要是可执行文件自己的代码
（Rust 应用约 16 MiB，带 QuickJS 的 TSX 应用约 20 MiB）；*PSS* 再加上按进程分摊的共享库页面；*RSS* 把共享库页面全部计入，
大部分是每个 GTK 应用都会映射的 GTK 和 GPU 驱动：

<div class="data-table">

| 应用 | 渲染器 | 私有脏页 | USS | PSS | RSS | 比 GTK 窗口多 |
|---|---|---|---|---|---|---|
| 只有一个 label 的 GTK 4 窗口，作为参照 | GL（`ngl`） | 36.7 | 37.0 | 48.8 | 129.4 | |
| Rust 应用（`nsh init --template rust`） | GL | 41.6 | 57.4 | 69.2 | 150.3 | +4.9 |
| TSX 应用（`nsh init --template ts`） | GL | 45.4 | 65.9 | 78.6 | 162.9 | +8.7 |
| 只有一个 label 的 GTK 4 窗口 | Cairo（`GSK_RENDERER=cairo`） | 15.2 | 15.3 | 24.7 | 81.8 | |
| Rust 应用 | Cairo | 19.1 | 34.4 | 43.9 | 101.5 | +3.9 |
| TSX 应用 | Cairo | 24.3 | 44.2 | 54.5 | 115.4 | +9.1 |

</div>

*比 GTK 窗口多*按私有脏页比较：NSH 在一个裸 GTK 窗口之上增加的内存，即引擎、布局、渲染器和模块，TSX 应用还有 QuickJS 和应用代码；
其余都属于 GTK 和驱动。使用 GL 时，GTK 窗口和 Rust 应用各有一次启动多占约 60 MiB（私有脏页 99.4 和 98.6 MiB）；
裸 GTK 窗口同样如此，因此这部分来自驱动，表中给出的是另一次启动。样本见[原始记录](https://github.com/longbridge/nsh/blob/main/docs/benchmarks/linux-memory-baseline-2026-11-05.json)。

#### Linux 启动内存调查（2026-11-05）

在版本 `e4cc287dd` 上单独测量：Intel i7-13700KF、31 GiB 内存、NVIDIA RTX 3060 Ti GDDR6X
（驱动 615.78.08）、GTK 4.24.1、Hyprland/Wayland，显示缩放 1.6×。本节单位为 **MiB**（1,048,576 字节）。
每行是两个独立进程在窗口浮动并调整至 480 × 640 点之后第 8 秒的范围，记录同时保留第 3 秒的数据。
两次启动之间保留文件系统和驱动缓存。release 运行器使用工作区的 fat LTO 和单个 codegen unit，测量仅统计应用进程。
最小 TSX 只挂载一个 `Text`；TSX 模板由 `nsh init --template ts` 生成；gallery 使用专用应用 id 和全新存储，
启动至手机布局的索引页。三个应用均运行 `--release` 构建的字节码包。

| 应用 / 渲染器 | RSS (MiB) | PSS (MiB) | USS (MiB) |
|---|---|---|---|
| GTK 标签 / GL | 129.2–129.4 | 48.8–49.1 | 37.0–37.2 |
| GTK 标签 / Cairo | 81.5–81.5 | 24.7–24.7 | 15.3–15.3 |
| 最小 TSX / GL | 161.8–162.1 | 78.2–78.5 | 65.5–65.8 |
| 最小 TSX / Cairo | 114.2–114.9 | 54.1–54.6 | 43.7–44.2 |
| TSX 模板 / GL | 164.4–164.5 | 80.4–80.5 | 67.6–67.7 |
| TSX 模板 / Cairo | 115.6–115.9 | 54.9–55.4 | 44.4–44.9 |
| Gallery 索引页 / GL | 256.5–257.4 | 162.9–163.9 | 147.3–148.3 |
| Gallery 索引页 / Cairo | 207.4–207.8 | 141.6–141.9 | 128.7–129.0 |

RSS 统计驻留页面；PSS 按实际共享进程数量分摊共享页；USS 是 `Private_Clean` 与 `Private_Dirty` 之和。
macOS footprint 和 Windows 私有工作集各有系统自己的计费规则，比较时需保留各自口径。
本节覆盖运行器进程，GPU 专有分配、合成器和 WebKit 子进程单独计量；驻留快照与启动峰值也属于不同指标。

#### 更小的运行器配置

仅启用 JS 的运行器以 `--no-default-features --features js` 构建，保留基础 UI 和 QuickJS。
完整运行器可选的 shader、editor、highlight、math、plot、rich-editor、zlib、crypto 和 WebView
采用各自关闭 feature 时的行为，适用于导入和行为符合该功能集的应用。完整 gallery 覆盖这些可选功能，使用完整运行器。

| 配置 | RSS (MiB) | PSS (MiB) | USS (MiB) |
|---|---|---|---|
| 最小 TSX，仅 JS / GL | 145.7–211.4 | 65.4–124.2 | 53.5–110.8 |
| 最小 TSX，仅 JS / Cairo | 96.9–97.2 | 40.1–40.1 | 30.6–30.6 |
| TSX 模板，仅 JS / Cairo | 97.6–97.6 | 40.2–40.3 | 30.6–30.8 |
| 最小 TSX，仅 JS / Cairo + GDK_DISABLE | 96.8–97.3 | 39.4–39.8 | 30.2–30.7 |

使用完整运行器时，Cairo 将最小应用的 RSS 从约 162 MiB 降至 114 MiB；仅启用 JS 的 Cairo 运行器约为
97 MiB RSS、31 MiB USS。这些配置的 RSS 均超过 **50 MB**（50,000,000 字节，47.7 MiB）；
USS 单独列出，以保持 RSS 目标的含义。Cairo 的内存数据来自静态页面，CPU 和帧耗时的权衡需用前面的动画、滚动场景测量。
在这台机器上，为仅启用 JS 的 Cairo 应用设置 `GDK_DISABLE=gl,vulkan,dmabuf` 基本没有额外收益。
GTK 将这些环境变量定义为调试控制项（[GTK 环境变量](https://docs.gtk.org/gtk4/running.html)）。

不同启动轮次之间有明显波动：完整最小应用在未设置 `GSK_RENDERER` 时为 164–229 MiB RSS；仅启用 JS、显式 GL 时为
146–211 MiB。不同轮次的高低值在第 8 秒仍然存在，原始记录保留整个范围，最低值代表一次实测而非保证值。
1200 × 800 窗口下，完整 gallery 的桌面布局打开初始的 Text 示例，约为 307–337 MiB RSS、189–219 MiB USS。
每次比较都需记录窗口大小和实际挂载的页面。

#### 实验说明了什么

- 渲染器和运行器功能集能够降低实测起步成本。可执行文件体积与驻留内存分别计量，内存收益以上面的进程测量为依据。
- gallery 整包约含 1.3 MiB 字节码和 4 MiB source map。拆包得到约 77 KiB 入口与 53 个 chunk，
  但 Linux release runner 加载共享模块 `ui.js` 时失败，所有拆包读数均被排除。有效的原生拆包方案需要提供静态 chunk、
  加载动态 chunk，并通过页面导航测试，再测量完整应用的内存收益。
- 引擎启动时读取相邻的 `bundle.js.map`（`Bundle::read_trusted`），按需符号化是一个优化方向。
  去掉 map 的探索性实验改变了 gallery 恢复的页面或启动覆盖值，因此这些结果被排除，当前实验没有确立其可重复的节省量。
- 图片解码成本同样属于框架与应用管线。图片密集页面需比较源尺寸、目标像素尺寸、缓存项及 CPU/GPU 副本。
  图片预算是上限而非预分配；桌面默认取内存的 1/16，最多 256 MiB，屏幕上视图持有租约的缓存项会保留。

#### 复现

在交互式 Linux 桌面运行，构建和测量文件放在工作区 `target/`，测试临时文件放在工作区以外。
同时记录 GPU/驱动、GTK 版本、窗口大小、缩放、外观、应用 id 和页面。下面的 `--size` 使用 Hyprland 的 Lua dispatchers；
其他合成器需自行固定窗口大小并省略这个参数。为基准测试的 gallery 副本在 `app.json` 设置新的专用 id，
让测试的页面恢复记录与日常使用分别保存。

```sh
mkdir -p target/agents/memory "$HOME/.cache/nsh-test-tmp"
export TMPDIR="$HOME/.cache/nsh-test-tmp"
cargo build --release -p nsh-cli -p nsh-linux-app
cp target/release/nsh-linux-app target/agents/memory/runner-full

target/release/nsh init target/agents/memory/hello --template ts
target/release/nsh build target/agents/memory/hello --release --out target/agents/memory/hello-bundle
target/release/nsh build examples/gallery --release --out target/agents/memory/gallery-bundle
python3 examples/gallery/tools/memory.py --bundle target/agents/memory/hello-bundle --out target/agents/memory/hello.json --size 480x640 -- target/agents/memory/runner-full
python3 examples/gallery/tools/memory.py --bundle target/agents/memory/gallery-bundle --out target/agents/memory/gallery.json --size 480x640 -- target/agents/memory/runner-full

cargo build --release -p nsh-linux-app --no-default-features --features js
cp target/release/nsh-linux-app target/agents/memory/runner-lean
python3 examples/gallery/tools/memory.py --bundle target/agents/memory/hello-bundle --out target/agents/memory/hello-lean.json --size 480x640 -- target/agents/memory/runner-lean

cc -O2 examples/gallery/tools/memory-gtk.c -o target/agents/memory/gtk $(pkg-config --cflags --libs gtk4)
python3 examples/gallery/tools/memory.py --out target/agents/memory/gtk.json --size 480x640 -- target/agents/memory/gtk
```

脚本默认每个渲染器启动三个进程，在第 3、10 秒采样；本次调查使用 `--repeats 2 --seconds 3,8`。
输出包括总量、各映射的驻留量与窗口信息，进程提前退出或记录 JS 启动错误时会失败。
[测量记录](https://github.com/longbridge/nsh/blob/main/docs/benchmarks/linux-memory-2026-11-05.json) 保留各次采样、部分文件映射及被排除的实验。


### 应用体积

用 `nsh init` 的每种模板生成的 hello world 应用，以及两个实际在用的应用，由 `nsh package --target linux` 为 x86_64 构建。运行器是应用唯一的可执行文件；
压缩包是它发布用的 `.tar.gz`。hello world 都以链接时优化构建并去除符号（`CARGO_PROFILE_RELEASE_LTO=fat`、
`CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1`、`CARGO_PROFILE_RELEASE_STRIP=true`），2026-12-07 在 main `968b7abd7` 上测得：

<div class="data-table">

| 应用 | 编写语言 | 运行器 | 压缩包 |
|---|---|---|---|
| Hello world（`--template rust`） | Rust | 24.3 MB | 11.1 MB |
| Hello world（`--template ts`） | TSX，运行在 QuickJS 上 | 23.1 MB | 10.8 MB |
| Hello world（`--template mixed`） | TSX 加一个 Rust crate | 43.6 MB | 19.7 MB |
| [sysmon](https://github.com/huacnlee/sysmon) 0.1.3 | Rust | 20.9 MB（去除符号后） | 9.7 MB |
| [Omasend](https://github.com/huacnlee/omasend) 0.2.0 | Rust | 22.3 MB | 9.8 MB |

</div>

TSX 运行器包含 QuickJS 运行时、原生模块和渲染器；应用自己的代码是运行器旁边的 bundle，hello world 的不到 1 KB。

这些数字来自：

- **渲染器**：在 NVIDIA 驱动下，NSH 使用 GSK 的 GL 渲染器绘制，在那里它每帧的开销只是 Vulkan 渲染器的一小部分（Animations 演示：每帧绘制 ~1 ms，Vulkan 下约 9.5 ms）。仍可用 `GSK_RENDERER` 指定渲染器。
- **Canvas 栅格**：每个 canvas 只栅格化一次，分成保存在 GPU 上的 256 px 图块。动画值变化时，只重绘读取它的操作覆盖的区域，并叠加在绘制中静态部分保留下来的像素上；看不见的 canvas 会等到滚入视野再绘制。
- **路径只暂存一次**：长路径之后的 `fillRect` 和 `fillText` 会把路径留在原处，直到再次用到它（一条 400 点的折线加 240 根柱子：0.63 ms）。

## macOS（AppKit）

测量环境：NSH 0.8.1（发布版 `nsh` 及其预编译运行时、`v0.8.1` 的 gallery），Mac mini（Apple M6，12 核，32 GB），屏幕锁定，显示刷新约 52 Hz。
gallery 运行在 1200 × 800 的窗口里，所有读数都由 `examples/gallery/tools/perf.py` 自动采集（`nsh test --target macos --fps`，每秒一行；CPU 指整个进程，
以单核的百分比计，GPU 是它占用 GPU 的比例）。阶段是主线程每帧的开销：*tick*（display link 上的原生动画）和 *canvas*（重放绘制）。
这一节此前的数字来自 MacBook Pro（Apple M3）的内置 120 Hz ProMotion 显示屏和旧版 gallery；在 52 Hz 下，FPS 一列反映的是锁屏显示的刷新率，不是 NSH 能画多快。

### 动画演示

<div class="data-table">

| 演示 | FPS | 帧 p95 | CPU | GPU |
|---|---|---|---|---|
| Stocks：22 条实时走势线、分时图、盘口、逐笔成交 | 36–38 | 15.0–15.7 ms | 57–60% | 0% |
| Canvas：仪表盘、时钟、点阵 | 51 | 12.2 ms | 6% | 0% |
| Animations：三个原生循环、弹簧、序列 | 51 | 0.7–1.3 ms | 6–7% | 0% |

</div>

Stocks 比以前慢。在 MacBook Pro 上它每秒画满 120 帧，帧 p95 2.7–3.7 ms，CPU 33–36%；这里显示每秒 52 次刷新，它只画 36–38 帧，主线程每帧在 tick 上花 8.0–8.7 ms（其中 2.5 ms 在重放 canvas），GPU 一列为 0%。gallery 的第一页显示同类实时数据，读数相同（每秒 31–33 帧，帧 p95 14.9–15.8 ms，CPU 53–54%）。

在 MacBook Pro（Apple M3，内置 120 Hz 屏亮着且未锁屏，发布版 0.8.1 和 `v0.8.1` gallery）上重测：Stocks 每秒画 116–119 帧（共 120），帧 p95 6.7–6.8 ms，2% 的帧超过一次刷新，CPU 67–71%，主线程每帧在 tick 上花 2.9 ms；Canvas 每秒 111–119 帧，3.8–5.0 ms，12–17%；Animations 每秒 119 帧，1.0–2.8 ms，14–18%。Mac mini 上的 36–38 帧多半来自锁屏。同一台机器上把发布版 0.8.0（其 gallery 的 Stocks 页与 0.8.1 相同）和 0.8.1 交替运行：较安静的几轮里 0.8.0 是 6.8–6.9 ms、67–73%，0.8.1 是 9.0 ms、73%，而上面 0.8.1 的第一次运行是 6.7–6.8 ms；较忙的几轮两者都是 8.3–36 ms。测量时这台机器同时在跑其他工作（8 核负载 10–16，最后几轮超过 100），这些差别在噪声范围内，看不出 0.8.1 有明确的回退；这些数字只能看作上限。Stocks 的耗时和 CPU 约为此前 MacBook Pro 数据的两倍，原因需要在空闲的机器上再测。

### 每个页面

`v0.8.1` gallery 的每个页面，打开时和测试滚动它时，同样在 1200 × 800 的窗口里。和 Linux 一样，*FPS* 是有东西在动时的帧率（以相邻帧间隔的中位数换算）；在这台显示器的 52 Hz 下，滚动的每一帧都紧接上一次刷新。*超过一次刷新*是耗时超过 8.3 ms 的帧所占比例。没有东西在动的页面不画帧，CPU 1–2%，表中不列。有三个页面没有测到：测试分不清 Command 页的入口和页面里同名的控件（`label:Command` 匹配到两个视图），又在 Keyboard 页停住，所以 Keyboard 和 Standard APIs 没有读数。DataTable 页滚动时没有画出测试能读到的帧（滚动了 404 秒，CPU 25–41%），也不列。

<div class="data-table">

| 页面 | 帧的来源 | FPS | 帧 p95 | 超过一次刷新 | CPU |
|---|---|---|---|---|---|
| Home | 静止时也在动 | 31 | 14.9 ms | 0% | 53% |
| Home，滚动 | 滚动 | 33 | 14.9 ms | 0% | 54% |
| Text，滚动 | 滚动 | 52 | 0.8 ms | 0% | 4% |
| Image，滚动 | 滚动 | 53 | 0.4 ms | 0% | 5% |
| Scroll，滚动 | 滚动 | 52 | 0.7 ms | 1% | 6% |
| List，滚动 | 滚动 | 52 | 5.4 ms | 1% | 7% |
| Canvas | 静止时也在动 | 51 | 12.2 ms | 0% | 6% |
| Canvas，滚动 | 滚动 | 52 | 0.8 ms | 0% | 6% |
| Shader | 静止时也在动 | 52 | 0.6 ms | 0% | 12% |
| Shader，滚动 | 滚动 | 52 | 0.8 ms | 0% | 13% |
| WebView，滚动 | 滚动 | 52 | 0.6 ms | 1% | 4% |
| Video，滚动 | 滚动 | 52 | 0.3 ms | 0% | 5% |
| Accordion，滚动 | 滚动 | 53 | 0.2 ms | 0% | 4% |
| Avatar，滚动 | 滚动 | 53 | 0.2 ms | 0% | 4% |
| Button，滚动 | 滚动 | 53 | 0.3 ms | 0% | 4% |
| Carousel | 静止时也在动 | 52 | 0.3 ms | 1% | 2% |
| Carousel，滚动 | 滚动 | 54 | 0.3 ms | 0% | 3% |
| Checkbox，滚动 | 滚动 | 53 | 0.2 ms | 1% | 4% |
| Collapsible，滚动 | 滚动 | 53 | 0.2 ms | 0% | 3% |
| ColorPicker，滚动 | 滚动 | 52 | 2.5 ms | 1% | 4% |
| Combobox，滚动 | 滚动 | 52 | 2.4 ms | 1% | 4% |
| DatePicker，滚动 | 滚动 | 52 | 2.0 ms | 2% | 5% |
| DiffView，滚动 | 滚动 | 52 | 0.2 ms | 0% | 5% |
| Dock，滚动 | 滚动 | 52 | 0.3 ms | 1% | 5% |
| Editor，滚动 | 滚动 | 52 | 0.3 ms | 1% | 5% |
| EmojiPicker，滚动 | 滚动 | 53 | 0.6 ms | 0% | 4% |
| HoverCard，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| Input，滚动 | 滚动 | 51 | 3.1 ms | 0% | 7% |
| Link，滚动 | 滚动 | 52 | 0.4 ms | 0% | 4% |
| Menu，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| NavStack，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| NumberInput，滚动 | 滚动 | 52 | 3.2 ms | 0% | 5% |
| OtpInput，滚动 | 滚动 | 52 | 0.3 ms | 0% | 4% |
| Pagination，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| Plot | 静止时也在动 | 52 | 0.2 ms | 0% | 4% |
| Plot，滚动 | 滚动 | 52 | 0.5 ms | 0% | 6% |
| Popover，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| Progress | 静止时也在动 | 52 | 0.2 ms | 0% | 3% |
| Progress，滚动 | 滚动 | 52 | 0.4 ms | 0% | 4% |
| Radio，滚动 | 滚动 | 53 | 0.2 ms | 0% | 4% |
| Resizable，滚动 | 滚动 | 53 | 0.2 ms | 0% | 4% |
| RichEditor，滚动 | 滚动 | 52 | 0.2 ms | 0% | 3% |
| Select，滚动 | 滚动 | 52 | 0.2 ms | 1% | 4% |
| Sheet，滚动 | 滚动 | 52 | 0.2 ms | 0% | 3% |
| Slider，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| SplitView，滚动 | 滚动 | 52 | 0.2 ms | 0% | 3% |
| Switch，滚动 | 滚动 | 52 | 0.3 ms | 0% | 4% |
| Tabs，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| Terminal，滚动 | 滚动 | 52 | 0.3 ms | 0% | 4% |
| TextView，滚动 | 滚动 | 52 | 0.3 ms | 0% | 4% |
| Toast，滚动 | 滚动 | 52 | 0.3 ms | 0% | 4% |
| Toggle，滚动 | 滚动 | 52 | 0.4 ms | 0% | 5% |
| Toolbar，滚动 | 滚动 | 52 | 1.4 ms | 0% | 4% |
| Tooltip，滚动 | 滚动 | 52 | 0.3 ms | 0% | 4% |
| Tree，滚动 | 滚动 | 52 | 0.4 ms | 0% | 5% |
| Stocks | 静止时也在动 | 38 | 15.0 ms | 0% | 57% |
| Stocks，滚动 | 滚动 | 37 | 15.7 ms | 0% | 60% |
| AI Chat，滚动 | 滚动 | 52 | 12.0 ms | 0% | 5% |
| Photos，滚动 | 滚动 | 52 | 3.8 ms | 0% | 5% |
| Block editor，滚动 | 滚动 | 52 | 0.3 ms | 0% | 5% |
| Styles | 静止时也在动 | 52 | 0.3 ms | 0% | 3% |
| Styles，滚动 | 滚动 | 52 | 1.0 ms | 0% | 6% |
| Tailwind | 静止时也在动 | 52 | 0.3 ms | 0% | 4% |
| Tailwind，滚动 | 滚动 | 52 | 0.5 ms | 0% | 5% |
| Patterns，滚动 | 滚动 | 53 | 0.3 ms | 0% | 4% |
| Animations | 静止时也在动 | 51 | 0.7 ms | 0% | 6% |
| Animations，滚动 | 滚动 | 52 | 1.3 ms | 0% | 7% |
| Gestures | 静止时也在动 | 52 | 0.2 ms | 0% | 2% |
| Gestures，滚动 | 滚动 | 52 | 0.3 ms | 0% | 4% |
| Physics，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| Collapsing header，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| System | 静止时也在动 | 52 | 0.2 ms | 0% | 4% |
| System，滚动 | 滚动 | 52 | 0.3 ms | 0% | 4% |
| Storage，滚动 | 滚动 | 52 | 0.9 ms | 1% | 4% |
| Updater，滚动 | 滚动 | 52 | 0.2 ms | 0% | 3% |
| Notifications，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| Sound，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| URL scheme，滚动 | 滚动 | 52 | 0.2 ms | 0% | 4% |
| Windows，滚动 | 滚动 | 52 | 0.2 ms | 0% | 3% |
| Tray，滚动 | 滚动 | 52 | 0.1 ms | 0% | 3% |
| Global shortcut，滚动 | 滚动 | 52 | 0.1 ms | 0% | 3% |

</div>

### 内存

启动 3 秒后的静止内存（release 运行时）。*占用（footprint）*是 macOS 计入这个进程的内存（活动监视器显示的值）；*常驻内存*还包含系统共享库的页面。TSX 计数器和 AppKit 窗口在 Mac mini 上用 0.8.1 重测，Rust 应用于 2026-12-07 重测（crates.io 上的 0.8.1，`cargo build --release`，footprint 用 `top` 读取）：

<div class="data-table">

| 应用 | 窗口 | 占用 | 常驻内存（RSS） |
|---|---|---|---|
| Rust 应用（`nsh init --template rust`） | 480 × 640 | ~22 MB | ~100 MB |
| TSX 计数器（`examples/counter`） | 应用自己的窗口 | ~26.5 MB | ~108 MB |
| 只有一个 label 的 AppKit 窗口，作为参照 | 480 × 640 | ~18.8 MB | ~80 MB |

</div>

这次浏览分两个进程跑完（第二个从 Command 页之后接着测）。第一个进程在第一页占用 155–270 MB，Text 到 Combobox 各页 190–370 MB；第二个进程 DataTable 到 Tree 各页 200–285 MB，Stocks 页 345–400 MB，之后各页 285–365 MB。增长的是它有意保留的缓存（解码后的图片，上限 128 MB；文档）以及首次使用时加载的框架（网页视图用的 WebKit）。

### 应用体积

用 `nsh init` 的每种模板生成的 hello world 应用，由 `nsh package --target macos` 为 Apple 芯片（arm64）构建，与 Linux 一样以链接时优化构建并去除符号；以及上面两个应用为 Apple 芯片发布的版本。
可执行文件是 `.app` 里的运行器；zip 是压缩后的 `.app`（`ditto -c -k`）。模板用 2026-12-05 的 nightly（`2e42bb9`）测量，它包含 0.8.1 缺少一部分的体积优化（#3856、#3857、#4193）。Rust 模板按 #4846 生成的 `Cargo.toml` 测量：它只打开 `nsh-platform-macos` 的 `svg` 特性，打包的运行器只加上应用代码用到的特性。#4846 之前模板打开全部特性（编辑器、富文本编辑器、图表、终端、公式、代码高亮、着色器等），可执行文件 19.0 MB（zip 后 9.1 MB），比 TSX 模板还大。mixed 模板按 #4848 在 2026-12-07 的 main（`4e7cd3f`）上测量：它的运行器与 TSX 应用一样，只保留 bundle 导入的 `nsh/base` 组件。

<div class="data-table">

| 应用 | 编写语言 | 可执行文件 | 压缩后的 `.app` |
|---|---|---|---|
| Hello world（`--template rust`） | Rust | 13.8 MB | 6.6 MB |
| Hello world（`--template ts`） | TSX，运行在 QuickJS 上 | 17.6 MB | 8.6 MB |
| Hello world（`--template mixed`） | TSX 加一个 Rust crate | 18.2 MB | 8.8 MB |
| [sysmon](https://github.com/huacnlee/sysmon) 0.1.3 | Rust | 21.6 MB | 8.4 MB（它发布的 `.tar.gz`） |
| [Omasend](https://github.com/huacnlee/omasend) 0.2.0 | Rust | 18.4 MB | 9.7 MB（它发布的 `.tar.gz`） |

</div>

这些数字来自：

- **只为变化绘制帧**：display link 在原生动画运行时跳动，并随动画一起停止；动画随页面一起停止（视图删除时它的关键帧动画结束，循环在组件的 `cleanup` 中停止）。
- **Canvas 在开销最小的地方绘制**：频繁重绘的 canvas（动画、实时数据）在 Core Animation 的线程上异步绘制（`drawsAsynchronously`），不占用主线程；偶尔才重绘的 canvas 直接在主线程上绘制，省下异步绘制占用的显存。动画值变化时只重绘读取它的操作覆盖的区域。
- **保留 canvas 的静态部分**：绘制内容稳定后，第一个动画操作之前较长的部分保留为一个图层；每帧绘制这个图层，只重放动画的其余部分，并直接在主线程上完成（Canvas 页的仪表盘、时钟和点阵：不占 GPU，内存减半）。
- **内容变化时才绘制**：文本和 canvas 绘制在各自的 layer 里，内容或尺寸变化时才重绘，移动或滚动时不重绘。

## Windows（Win32、Direct2D）

测量环境：一台 Windows 11 台式机（Intel Core i7-13700KF，32 GB，NVIDIA GeForce RTX 3060 Ti），4K 144 Hz 显示器、150% 缩放，
release 构建，gallery 运行在 1200 × 800 的窗口里（1800 × 1200 像素），所有读数都由 `examples/gallery/tools/perf.py` 自动采集
（`nsh test --target windows --fps`，每秒一行；CPU 指整个进程，以单核的百分比计）。阶段是主线程每帧的开销：*paint*（Direct2D
绘制窗口）以及其中的 *canvas*（录制和重放绘制）。

### 动画演示

<div class="data-table">

| 演示 | FPS | 帧 p95 | 每帧 paint / canvas | CPU |
|---|---|---|---|---|
| Stocks：22 条实时走势线、分时图、盘口、逐笔成交 | 144 | 3.7–4.3 ms | 1.4 / 0.13 ms | 36–43% |
| Canvas：仪表盘、时钟、点阵 | 144 | 1.0–2.0 ms | 0.8–1.4 / 0.05 ms | 21–35% |
| Animations：三个原生循环、弹簧、序列 | 144 | 1.0–3.6 ms | 0.9–1.9 ms | 20–41% |

</div>

Stocks 每秒 commit 16–17 次，每次在引擎线程上用时最多 2.1 ms 的 JS 和 1.7 ms 的 core（p95）。

> [!NOTE]
> 动画让视图在大片区域里移动的页面，在这里的 CPU 占用比 Linux 和 macOS 高（Animations 为 20–41%，而那两者为 5–13%；Gestures 为 36%，
> 而那两者为 1–5%）。Windows 的一帧会在主线程上用 Direct2D 重画变化区域里的每一个视图：一个变大的圆环每帧都要重画它下面的卡片。
> 在 macOS 上，Core Animation 在 GPU 上直接移动、缩放和淡化它保留的 layer，不需要重画；在 Linux 上，GSK 保留没有变化的渲染节点。
> 此外，这里的数字是每秒 144 帧、1800 × 1200 像素下的读数。

### 每个页面

gallery 的每个页面，打开时以及测试滚动它时，同样在 1200 × 800 的窗口里。与 Linux 和 macOS 一样，*FPS* 是有东西在动时的速率（每个相邻绘制帧间隔的中位数一帧）；
达到显示器的 144 时，动画或滚动的每一帧都在上一帧之后的下一次刷新到来。*超过一次刷新*是耗时超过一次刷新（6.9 ms）的帧所占的比例。
静止的页面不绘制帧，CPU 为 0–2%。图片的 GIF 和 WebP 按各自的帧率播放（这里约 40 FPS）。Physics、Overlays、Menus 和 Storage
在 900 × 500 的窗口里测量，在那里它们有足够的内容可以滚动。

<div class="data-table">

| 页面 | 帧的来源 | FPS | 帧 p95 | 超过一次刷新 | CPU |
|---|---|---|---|---|---|
| Stocks | 实时数据、原生循环 | 144 | 3.9 ms | 0% | 36% |
| Stocks，滚动中 | 实时数据、滚动 | 144 | 4.3 ms | 0% | 43% |
| Photos，滚动中 | 滚动 | 143 | 2.1 ms | 0% | 9% |
| Lists，滚动中 | 滚动 | 144 | 2.0 ms | 1% | 19% |
| Scrolling，滚动中 | 滚动 | 143 | 2.1 ms | 0% | 7% |
| Navigation，滚动中 | 滚动 | 144 | 0.8 ms | 0% | 9% |
| Form，滚动中 | 滚动 | 144 | 0.8 ms | 0% | 12% |
| Resizable，滚动中 | 滚动 | 143 | 0.4 ms | 0% | 4% |
| Dock，滚动中 | 滚动 | 144 | 0.5 ms | 1% | 5% |
| Gestures | 弹簧、脉动的圆环 | 144 | 1.8 ms | 0% | 36% |
| Physics，滚动中 | 滚动（900 × 500 窗口） | 144 | 0.8 ms | 0% | 4% |
| Animations | 原生循环 | 144 | 1.0 ms | 0% | 28% |
| Canvas，滚动中 | 滚动、原生循环 | 144 | 2.0 ms | 0% | 35% |
| Styles，滚动中 | 滚动、摇摆的变换 | 144 | 2.1 ms | 0% | 39% |
| Tailwind | `animate-*` 工具类 | 144 | 0.6 ms | 0% | 19% |
| Text，滚动中 | 滚动 | 144 | 1.6 ms | 0% | 8% |
| Text View，滚动中 | 滚动 | 144 | 1.1 ms | 0% | 10% |
| Images，滚动中 | 滚动、GIF 和 WebP 的帧 | 143 | 4.8 ms | 2% | 23% |
| Components，滚动中 | 滚动 | 144 | 1.0 ms | 1% | 11% |
| Overlays，滚动中 | 滚动（900 × 500 窗口） | 144 | 0.6 ms | 0% | 1% |
| Menus，滚动中 | 滚动（900 × 500 窗口） | 144 | 0.6 ms | 0% | 2% |
| Controls | 过渡 | 117–144 | 1.5 ms | 0% | 22% |
| Web and video，滚动中 | 滚动 | 144 | 1.6 ms | 0% | 15% |
| System | `requestAnimationFrame`、定时器 | 144 | < 0.1 ms | 0% | 1% |
| Storage，滚动中 | 滚动（900 × 500 窗口） | 144 | 0.5 ms | 0% | 1% |

</div>

### 内存

启动 3 秒后的静止内存（release 运行器，1200 × 800 的窗口）。*专用工作集*是只有这个进程使用的内存（任务管理器“内存”一列的值）；
*专用字节*是它提交的内存；*工作集*还包含它与其他进程共享的系统库的页面（Direct3D、Direct2D、DirectWrite、GPU 驱动）：

<div class="data-table">

| 应用 | 专用工作集 | 专用字节 | 工作集 |
|---|---|---|---|
| Rust 应用（`nsh init --template rust`） | ~14 MB | ~60 MB | ~53–71 MB |
| TSX 计数器（`examples/counter`） | ~15 MB | ~61 MB | ~56–71 MB |

</div>

浏览 gallery 的过程中，工作集在 Stocks 页约 108–115 MB，从 Canvas 页起约 230 MB，从 Text View 页起约 320–340 MB，
Web and video 页打开 WebView2 之后约 390–405 MB（网页运行在 WebView2 自己的进程里），增长的是它有意保留的缓存（解码后的图片，
上限 128 MB；Text View 页的文档）。

### 应用体积

用 `nsh init` 的每种模板生成的 hello world 应用，由 `nsh package --target windows` 为 x86_64 构建（Rust 运行器与 Linux 一样以链接时优化构建并去除符号）。
可执行文件是应用的 `<Name>.exe`；zip 是写在它的目录旁边的 `.zip`：

<div class="data-table">

| 应用 | 编写语言 | 可执行文件 | Zip |
|---|---|---|---|
| Hello world（`--template rust`） | Rust | 27.4 MB | 11.7 MB |
| Hello world（`--template ts`） | TSX，运行在 QuickJS 上 | 25.3 MB | 10.9 MB |
| Hello world（`--template mixed`） | TSX 加一个 Rust crate | 26.3 MB | 11.5 MB |

</div>

这些数字来自：

- **只为变化绘制帧，只画变化的地方**：按合成器节奏运行的 ticker 只在原生动画、过渡或帧回调运行时跳动。一帧只在窗口保留的像素上
  重画变化视图的区域（它原来的位置和现在的位置），并且只把这些区域交给合成器（Stocks：每帧约 34 个视图）。
- **Canvas 只录制动画部分**：绘制被录制为 Direct2D 的 command list，是矢量的，任意缩放都清晰。动画值变化时，只重新录制从第一个读取动画值的操作开始的部分，
  之前的部分保留（Stocks：22 条脉动的走势线和分时图，每秒约 26 ms 的录制）。
- **只绘制看得见的部分**：滚动视图或裁剪视图中不在视野内的子视图不进入这一帧，没有自身内容的视图只绘制背景和边框。

## iOS（UIKit）

以下是 NSH 0.8.1 的数字（发布版 `nsh`、它的预编译 iOS 运行时 `nsh-ios-macos-arm64` 和 `v0.8.1` 的 gallery）。测量环境：iOS 模拟器（iPhone 18 Pro，iOS 27.0，运行在上面那台 MacBook Pro 上），与上面相同的浏览流程（`perf.py --target ios`：
`nsh test --target ios --fps`，以 UIKit 收到的手指触摸操作），分几段运行，每段重新打开 gallery。`v0.8.1` 的 `perf.py` 会指定窗口尺寸，`--target ios` 不接受，所以这几次运行去掉了它。模拟器以 60 Hz 呈现；在配有 ProMotion 屏幕的 iPhone 上，NSH 的 display link
以屏幕的 120 Hz 运行（`nsh package` 构建的应用和开发宿主通过 `CADisableMinimumFrameDurationOnPhone` 请求它）。阶段是 *tick*（原生动画）、
*drain*（应用引擎的批次）和 *scroll*（跟随滚动视图的工作：列表、吸顶单元格、绑定的值）。测量时这台 Mac 同时在跑其他工作（其他模拟器和构建，8 核负载 30 到 250 以上），CPU 和帧耗时只能看作上限。

<div class="data-table">

| 页面 | 帧的来源 | FPS | 帧 p95 | 超过一次刷新 | CPU |
|---|---|---|---|---|---|
| Home，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 8% |
| Text，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 5% |
| Image，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 8% |
| Scroll，滚动中 | 滚动 | 60 | 0.1 ms | 1% | 6% |
| List，滚动中 | 滚动 | 60 | 1.2 ms | 0% | 10% |
| Canvas | 静止时也在动 | 60 | 0.3 ms | 0% | 11% |
| Canvas，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 14% |
| Shader | 静止时也在动 | 60 | 0.2 ms | 0% | 13% |
| Shader，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 8% |
| WebView，滚动中 | 滚动 | 60 | 0.2 ms | 1% | 8% |
| Video，滚动中 | 滚动 | 60 | 0.1 ms | 1% | 8% |
| Accordion，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 8% |
| Avatar，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 9% |
| Button，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 8% |
| Carousel | 静止时也在动 | 60 | 0.4 ms | 1% | 3% |
| Carousel，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 8% |
| Checkbox，滚动中 | 滚动 | 60 | 0.4 ms | 0% | 9% |
| Collapsible，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 9% |
| Combobox，滚动中 | 滚动 | 60 | 0.4 ms | 1% | 11% |
| DataTable | 静止时也在动 | 30 | 0.2 ms | 0% | 20% |
| DataTable，滚动中 | 滚动 | 30 | 0.2 ms | 0% | 20% |
| DatePicker，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 6% |
| DiffView，滚动中 | 滚动 | 60 | 0.1 ms | 1% | 8% |
| Dock，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 8% |
| Editor，滚动中 | 滚动 | 60 | 0.2 ms | 1% | 12% |
| EmojiPicker，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 10% |
| HoverCard，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 10% |
| Input，滚动中 | 滚动 | 60 | 0.5 ms | 0% | 11% |
| Link，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 10% |
| Menu，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 10% |
| NavStack，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 11% |
| NumberInput，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 10% |
| OtpInput，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 12% |
| Pagination，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 9% |
| Plot，滚动中 | 滚动 | 60 | 0.7 ms | 0% | 19% |
| Popover，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 9% |
| Progress | 静止时也在动 | 60 | 0.4 ms | 0% | 5% |
| Progress，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 7% |
| Radio，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 6% |
| RichEditor，滚动中 | 滚动 | 60 | 0.1 ms | 2% | 9% |
| Select，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 7% |
| Sheet，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 11% |
| Slider，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 10% |
| SplitView，滚动中 | 滚动 | 60 | 0.2 ms | 1% | 11% |
| Switch，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 7% |
| Tabs，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 6% |
| Terminal，滚动中 | 滚动 | 60 | 0.1 ms | 1% | 7% |
| TextView，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 6% |
| Toast，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 9% |
| Toggle，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 10% |
| Toolbar，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 11% |
| Tooltip，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 7% |
| Standard APIs，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 10% |
| Sound，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 10% |
| URL scheme，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 8% |
| Windows，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 8% |
| Tray，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 8% |
| Global shortcut，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 8% |
| Tree，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 9% |
| Stocks | 静止时也在动 | 60 | 0.3 ms | 0% | 21% |
| Stocks，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 22% |
| Photos，滚动中 | 滚动 | 60 | 0.8 ms | 2% | 5% |
| Block editor，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 10% |
| Styles | 静止时也在动 | 60 | 0.2 ms | 1% | 3% |
| Styles，滚动中 | 滚动 | 60 | 0.5 ms | 0% | 8% |
| Tailwind，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 9% |
| Patterns，滚动中 | 滚动 | 60 | 0.3 ms | 1% | 5% |
| Animations | 静止时也在动 | 60 | 0.6 ms | 0% | 5% |
| Animations，滚动中 | 滚动 | 60 | 0.6 ms | 0% | 9% |
| Gestures | 静止时也在动 | 60 | 0.2 ms | 0% | 2% |
| Gestures，滚动中 | 滚动 | 60 | 0.3 ms | 0% | 8% |
| Collapsing header，滚动中 | 滚动 | 60 | 1.6 ms | 0% | 10% |
| System | 静止时也在动 | 60 | 0.2 ms | 0% | 4% |
| System，滚动中 | 滚动 | 60 | 0.2 ms | 0% | 5% |
| Storage，滚动中 | 滚动 | 60 | 0.2 ms | 1% | 8% |
| Updater，滚动中 | 滚动 | 60 | 0.1 ms | 0% | 10% |

</div>

*FPS* 与上面一样是有东西在动时的速率（以相邻帧间隔的中位数换算）：达到模拟器的 60 时，每一帧都在上一帧之后的下一次刷新到来。没有任何东西在动的页面不绘制帧，
静止时 CPU 为 1–2%，表中不列。Command 页不在浏览流程里（`label:Command` 匹配到两个视图），手机的首页没有 Keyboard 页。浏览流程分五段运行，每段重新打开 gallery（Tree 到 Notifications、Text 到 Input、Link 到 SplitView、Switch 到 TextView、Toast 到 Global shortcut）；模拟器里的开发宿主断开连接时一段就结束，下一段从后面的页面接着测。本地的 `perf.py` 在启动后先回到首页，并滚动首页直到页面的入口出现再点击。Notifications 页滚动时宿主不再执行步骤，所以它没有滚动读数。进程在 gallery 首页占用 90–96 MB，在 Text 到 Input 这一段的 24 个页面后增长到 229 MB（有意缓存的图片、编辑器的文档）。DataTable 每秒画 30 帧：它的帧跟随每秒 29–30 次 commit。

在 iPhone 17 Pro（ProMotion，120 Hz）上，以开发宿主单独运行一个 demo，动画页面每次刷新都绘制一帧：

<div class="data-table">

| 页面 | 帧的来源 | FPS | 帧 p95 | 超过一次刷新 | CPU | 内存 |
|---|---|---|---|---|---|---|
| Stocks | 实时数据、原生循环 | 120 | 0.2–0.3 ms | 0% | 46–70% | 41–43 MB |
| Canvas | 原生循环 | 120 | 0.1 ms | 0% | 25–36% | 37–38 MB |
| Animations | 原生循环 | 120 | 0.2 ms | 0% | 3–11% | 37 MB |

</div>

Stocks 每秒提交 20 次（每 50 ms 一次行情），每次在引擎线程上耗时 JS 1.5 ms、core 1.4 ms（p95 为 2.2 和 2.0 ms），
引擎线程的忙碌占比为 4–6%。

## Android（原生 View）

测量设备是 Pixel 10 Pro（Android 17，1080 × 2410）。屏幕最高 120 Hz，画面变化少时系统会降到 60 Hz。gallery 取自
2026-12-02 的 main（a43442ad3），由 `nsh package --target android` 打成 arm64 的 release 包；`nsh test --fps`
测量的是开发 host，不是这个包，所以由 `examples/gallery/tools/android_perf.py` 通过 `adb` 操作 gallery，读取 Android 自己记录的数据：
帧来自 `dumpsys gfxinfo`，启动时间来自 `am start -W`，内存来自 `dumpsys meminfo`。

### 启动时间、内存和体积

<div class="data-table">

| 项目 | 数值 |
|---|---|
| 冷启动到第一帧（`am start -W`，14 次） | 99–114 ms，中位数 103 ms |
| 刚启动时停在首页的内存（PSS，3 次） | 247–251 MB |
| 逛完所有页面回到首页的内存（PSS） | 474 MB |
| APK | 22.3 MB |
| `libnsh.so`（运行时、QuickJS 和原生模块） | 解压后 45.1 MB，APK 内 20.7 MB |

</div>

刚启动时的 247–251 MB 里，图形内存占 155–159 MB，包括窗口的缓冲区和已绘制内容的 GPU 纹理。其余是 native 堆 51 MB、
代码 23 MB、Java 堆 10 MB。

### 逐页测量

工具对首页上的每个页面依次做四件事：点开后测 1.5 s（push 动画和最初几帧），静置 3 s，在 2 s 内快速滑动三次，最后返回（1.5 s）。
每个阶段从 `gfxinfo` 读三个数：

- *卡顿*：Android 判定为迟到的帧所占比例。
- *丢失 vsync*：错过了 vsync 的帧数。
- *p90*：帧耗时的第 90 百分位，单位 ms。

表中是同一构建两轮测量的范围。短横表示这个阶段没有画帧：NSH 只在画面有变化时才绘制。

<div class="data-table">

| 页面 | 打开 | 静置 | 滑动 | 返回 |
|---|---|---|---|---|
| Styles | 61–80% / 7–10 / 150–450 ms | — | 4–5% / 13–14 / 11–12 ms | 6% / 0 / 9–20 ms |
| Carousel | 10–15% / 6–7 / 31–32 ms | 3% / 0 / 13–14 ms | 0.3% / 0 / 10 ms | 8–11% / 0–2 / 19–34 ms |
| Toolbar | 9–10% / 4–5 / 28–31 ms | — | 0.2–0.4% / 0 / 9 ms | 2% / 0 / 9–12 ms |
| TextView | 6–9% / 3 / 22–26 ms | — | 0.3% / 0 / 8–9 ms | 6–7% / 0 / 11–14 ms |
| DiffView | 7% / 1 / 26–31 ms | — | — | 3–6% / 0 / 5–6 ms |
| Editor | 3–7% / 1–2 / 19–30 ms | — | 0% / 0 / 7–8 ms | 6–7% / 0 / 12–16 ms |
| Animations | 1–2% / 2–3 / 10 ms | 0% / 0 / 10 ms | 6–8% / 7–10 / 25–26 ms | 2–6% / 0 / 15–17 ms |
| Shader | 0.6–2% / 0–2 / 14–16 ms | 1% / 0 / 15 ms | 2–3% / 1–2 / 15–16 ms | 7% / 0–1 / 17–20 ms |
| Stocks | 0.5–1% / 0 / 11 ms | 0.5–1% / 0–2 / 13 ms | 0.2% / 0 / 11 ms | 5% / 1 / 13 ms |
| Canvas | 0.5–2% / 0–2 / 13 ms | 0% / 0 / 9 ms | 0–0.2% / 0–1 / 11 ms | 0–4% / 0 / 11 ms |
| DataTable | 2–5% / 1–2 / 14–16 ms | 1–10% / 0 / 13–15 ms | 0.3–0.8% / 0 / 10–12 ms | 5% / 0 / 10–15 ms |
| Photos | 2–3% / 0–1 / 14–22 ms | — | 0–0.3% / 0 / 7–8 ms | 3–8% / 0 / 10–17 ms |
| Physics | 2–11% / 0–1 / 15–32 ms | — | — | 6% / 0 / 5–6 ms |
| Collapsing header | 3–13% / 0 / 17–30 ms | — | 0% / 0 / 7 ms | 2–6% / 0 / 7–17 ms |
| ColorPicker | 2–6% / 1 / 12–28 ms | — | 0.2–0.6% / 0–2 / 9 ms | 2–7% / 0 / 7–11 ms |
| Scroll | 3% / 1 / 15–31 ms | — | 0–0.5% / 0 / 9 ms | 6% / 0 / 12–14 ms |
| WebView | 4–5% / 1 / 17–30 ms | 0% / 0 / 8–11 ms | — | 6–7% / 0 / 6–16 ms |

</div>

Physics 和 Collapsing header 打开时各有一次读到 11% 和 13% 的卡顿，另一轮和后来补测的三次都是 2–3%。

其余 53 个页面在两轮中都没有超出下面的范围：

<div class="data-table">

| 阶段 | 卡顿 | 丢失 vsync | p90 |
|---|---|---|---|
| 打开 | ≤ 5% | ≤ 2 | ≤ 21 ms |
| 静置 | ≤ 1% | ≤ 1 | ≤ 12 ms |
| 滑动 | ≤ 1.2% | 0 | ≤ 10 ms |
| 返回 | ≤ 15% | ≤ 1 | ≤ 22 ms |

</div>

静置一行没有算 System：它的定时器 3 s 里只画 3–4 帧，其中 2 帧迟到。

多数页面返回时有 5–7% 的卡顿，来自 pop 动画最开始的几帧。Video 返回时最高，为 13–15%。"Keyboard" 和 "Standard APIs"
不在手机的首页上。

和 2026-11-27（c3978afe4）相比，变化的页面如下：

<div class="data-table">

| 页面 | 阶段 | 2026-11-27 | 2026-12-02 | 期间的修复 |
|---|---|---|---|---|
| Shader | 打开 | 52% / 44 / 53 ms | 0.6–2% / 0–2 / 14–16 ms | 只渲染看得见的 shader 视图（#3472），回读帧按整行复制（#3471） |
| Shader | 静置 | 55% / 87 / 38 ms | 1% / 0 / 15 ms | |
| Shader | 滑动 | 79% / 64 / 42 ms | 2–3% / 1–2 / 15–16 ms | |
| Styles | 打开 | 100% / 7 / 1050 ms | 61–80% / 7–10 / 150–450 ms | 减少离屏图层（#3482、#3489、#3597） |
| Styles | 滑动 | 85% / 24 / 117 ms | 4–5% / 13–14 / 11–12 ms | |
| Styles | 返回 | 67% / 0 / 900 ms | 6% / 0 / 9–20 ms | |
| Animations | 滑动 | 12% / 44 / 42 ms | 6–8% / 7–10 / 25–26 ms | 看不见的视图保持动画外观（#3508） |

</div>

除去多次测量之间的波动，没有页面比 2026-11-27 慢。Carousel 打开时的卡顿在 2026-11-27 读到 10%，现在是 10–15%。
在同一台手机上把 2026-11-27 的 APK 和现在的 APK 交替安装、各测三次，两者读数相同（卡顿 13–15%，丢失 vsync 4–6，
p90 27–31 ms）。

Styles 打开仍是最慢的阶段，最慢的一帧要 320–500 ms。这一帧里 UI 线程不到 20 ms，渲染线程约 160 ms。

## 测量应用

用同样的方式测量一个应用，在 `--target linux`、`macos`、`windows` 或 `ios` 上带上 `--fps` 和 `-v` 运行它的测试或步骤：

```sh
cargo build --release -p nsh-cli
python3 examples/gallery/tools/perf.py --target macos --only Stocks,Canvas   # gallery，逐页测量
echo 'await app.wait(5000)' | nsh -v test App.tsx --target linux --fps        # 任意应用
```

在 Android 上，安装 release APK，连上设备后运行 `android_perf.py`：

```sh
nsh package examples/gallery --target android --abi arm64-v8a -o out
adb install -r out/Gallery.apk
python3 examples/gallery/tools/android_perf.py --startup 7 --memory --out main.json   # 所有页面
python3 examples/gallery/tools/android_perf.py --only Styles,Carousel --out new.json
python3 examples/gallery/tools/android_perf.py --report main.json new.json            # 对比两次测量
```

