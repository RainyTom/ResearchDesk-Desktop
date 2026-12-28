<p align="center">
  <img src="assets/showcase/hero.png" alt="ResearchDesk 研舟：把证据、论文关系与研究方向放在同一个工作台" width="100%">
</p>

<h1 align="center">研舟 · ResearchDesk</h1>
<p align="center"><strong>把论文原文、论文关系、研究方向、实验记录交给同一个 Agent 工作区。</strong></p>
<p align="center">
  <a href="https://github.com/RainyTom/ResearchDesk-Desktop/releases/latest/download/ResearchDesk-win-x64.zip"><strong>下载 Windows x64 版</strong></a> ·
  <a href="https://github.com/RainyTom/ResearchDesk-Desktop/releases/latest">版本与校验值</a> ·
  <a href="https://github.com/RainyTom/ResearchDesk-Desktop/issues">反馈问题</a>
</p>

大多数科研 AI 会给你一段读起来很像综述的回答。但下一轮对话不一定还记得：这句话出自哪一页、当时为什么没走另一条路、那个数字是在什么条件下跑出来的。ResearchDesk 把来源、关系、判断和实验条件保存在课题里，每次 Agent 工作都从这些证据出发。

它是 Windows 原生的本地工作台，不替换你已有的 Obsidian、VS Code 或 PDF 工具。

## 1. 引用能回到原文，图的边也有依据

回答里的 `E2`、脉络图里的 `R2`、原文页码是三个独立指针。点击引用，左侧定位论据，右侧在对应 PDF 版本中高亮摘录；点击图中的关系，可以打开它自己的页码或来源。没有原文依据的连接不会用箭头伪装成方法继承。

<img src="assets/showcase/evidence.png" alt="回答中的论断与 HNSW 原文摘录左右对照" width="100%">

## 2. Paper Universe 区分“相关”和“演进”

普通论文图谱常把引用、相似度和推荐混在一起。ResearchDesk 的边的来源分开保存：成对摘录支持的扩展/适配才画方向箭头；文献表命中、单侧原文线索、报告链接和主题相似各有标签。

<img src="assets/showcase/universe.png" alt="公开向量检索样例的本地论文关系图" width="100%">

同一张图可以按研究问题展开局部脉络。下面三条论文中，NSG 与 HNSW 在建图机制上是对照；ACORN 在摘要中明确写出基于 HNSW 做带过滤条件的检索，才有根据连成扩展关系。

<img src="assets/showcase/conversation.png" alt="对话里的局部论文分支：HNSW 到 NSG 的对照、HNSW 到 ACORN 的扩展" width="100%">

只想查引用方向时打开 Citations：左侧查看本文引用谁，右侧查看本地库谁引用它，页码直接进入对应论文的文献表。

<details>
<summary>本地引文页示例</summary>

<img src="assets/showcase/citations.png" alt="HNSW 的参考文献和本地引用论文，带 PDF 页码" width="100%">
</details>

## 3. Research Context：课题的活记忆

一个课题开始时可以只有想法，不需要先写完问题、方法和指标。**Research Context** 把当前方向、论文依据、环境、固定参数、数据集与评测口径放在同一条持续更新的上下文里，Agent 用它约束下一步。

- **实验约束不是一次性提示词**：环境、seed、评价指标、数据版本进入每次课题推理，不需要重复粘贴。
- **判断可以改**：在脉络图上 `Pin`、`Exclude` 某条分支，或者修改解读、补充研究重点。应用后按课题记忆。
- **旧判断也能推翻**：先按课题保存上一版；清空或在后续对话中发现新证据，都可以把上一版恢复回预览，再决定要不要应用。
- **可见的上下文**：应用前能看到拟变化，应用后能查看 Agent 实际收到的上下文，不会悄悄丢掉你的选择。

<img src="assets/showcase/direction.png" alt="脉络图上把 ACORN 从排除改为固定重点的审阅界面" width="100%">

研究方向写入课题不会自动调用模型；下一次发送仍需核对材料与模型路由。只有当这一轮材料和方向不冲突时，旧方向才会随请求交给 Agent。原始摘录、文件路径和内部 ID 不进入方向摘要；旧解读和作者原文证据分开标明。

<details>
<summary>Research Context 编辑与查看界面（从雏形到完整约束）</summary>

<img src="assets/showcase/harness.png" alt="课题的 Research Context 设置与预览" width="100%">
</details>

## 4. 实验失败也留下可用的证据

科研日记最常缺的不是成功表格，而是失败后改了什么。每次实验可以绑定父节点、代码快照、参数、seed 和评价口径；失败运行保留标准错误和退出代码。你可以从失败点写下干预，让下一轮先固定变量、修正程序，再比较主指标。

<img src="assets/showcase/trajectory.png" alt="失败研究点与干预建议" width="100%">

<details>
<summary>实验规则与下一步依据</summary>

没有可靠来源的数字、不同协议下的对比，界面会拒绝给出“提升”。固定参数与本地/远端执行策略属于 Research Context，而不是散落在聊天消息里。

<img src="assets/showcase/paper-trail.png" alt="论文轨迹面板展示对应关系、依据和来源" width="100%">
</details>

## 5. 用自己选择的模型和工具

本地 GGUF、本机推理服务和云端兼容接口分别配置；翻译、问答、代码、写作可以选不同路由。云端发送前预览材料范围，不悄悄上传整个工作区。

代码、笔记、工程目录、PDF 可以选择本机任意兼容应用打开；按文件类型记住选择，但不改变 Windows 默认关联。每次打开仍显示路径、版本和参数；脚本不会通过默认关联被静默执行。

<p align="center"><img src="assets/showcase/open-with.png" alt="按文件类型选择外部应用，路径已隐去" width="520"></p>

## 下载、更新与构建

- [Windows x64 v0.1.0](https://github.com/RainyTom/ResearchDesk-Desktop/releases/tag/v0.1.0)：解压后运行 `research-desk.exe`，保留同目录运行库。论坛或 GitHub 自动生成的源码压缩包不是可运行程序。
- 在「设置 → 关于」可手动检查新版本。开启每日提醒后，应用运行时每天查询一次公开 GitHub Release；发现新版只提示，不自动下载或安装。
- 用户数据与数据库默认保存在本机应用数据目录；研究资料不随安装包分发。配置云端模型前，界面会列出目标和材料范围。安装包不包含研舟的微调翻译云服务及模型权重。

<details>
<summary>从源码构建</summary>

要求 Windows x64、MSVC 工具链、Windows SDK、Rust ≥ 1.95。准备运行库需要联网并校验固定版本依赖；论文编译可另装 Pandoc/MiKTeX。

```powershell
cargo run --locked -p xtask -- prepare
cargo build --locked --release -p research-desk
cargo run --locked -p xtask -- bundle
```

输出目录和 ZIP 路径在最后一条命令末尾。
</details>

**许可**：保留所有权利，供个人科研使用。仓库可见不构成通用开源许可；随包第三方组件适用各自许可证，位于分发包的 `licenses/`。
