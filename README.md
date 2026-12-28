<h1 align="center">
  <img src="assets/showcase/logo.png" width="40" height="40" alt="研舟 ResearchDesk logo"> 研舟 · ResearchDesk
</h1>

<p align="center"><strong>从 Auto Research 回到 Vibe Research</strong></p>
<p align="center">Agent 推进，人校准 · 本地知识库 · 证据链 · 研究上下文 · 可追溯实验</p>

<p align="center">
  <a href="https://github.com/RainyTom/ResearchDesk-Desktop/releases/latest/download/ResearchDesk-win-x64.zip"><img src="https://img.shields.io/badge/download-Windows%20x64%20v0.1.0-0B776B?style=flat-square" alt="Download Windows x64 v0.1.0"></a>
  <a href="https://github.com/RainyTom/ResearchDesk-Desktop/releases/latest"><img src="https://img.shields.io/github/v/release/RainyTom/ResearchDesk-Desktop?style=flat-square&color=163A56" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/built%20with-Rust%20%C2%B7%20egui-536B7F?style=flat-square" alt="Built with Rust and egui">
</p>
<p align="center">
  <a href="https://github.com/RainyTom/ResearchDesk-Desktop/releases/latest/download/ResearchDesk-win-x64.zip"><b>下载 Windows x64 版</b></a> ·
  <a href="https://github.com/RainyTom/ResearchDesk-Desktop/releases/latest">版本与校验值</a> ·
  <a href="https://github.com/RainyTom/ResearchDesk-Desktop/issues">反馈问题</a>
</p>

ResearchDesk 不是把一个课题丢给 Agent 等它交一篇报告。它把本地知识库、论文原文、论文关系、研究上下文、实验记录与写作放进同一个 Windows 原生工作区：**Agent 主动推进，人补充与纠偏，所有判断都能回到来源。**

这就是 Vibe Research：研究不是一次性生成的结果，而是一份由人和 Agent 持续维护、可以修改也可以质疑的上下文。

## 层级架构

<img src="assets/showcase/architecture-editorial.png" alt="研舟 ResearchDesk 分层架构：交互层，Library 知识库与证据，Research 研究与推进，共享来源与版本，能力与存储层" width="100%">

| 层 | 负责什么 | 主要模块 |
|---|---|---|
| 交互层 | Agent 主导推进，人随时补充判断、修正方向 | Library / Research 视图、对话、图谱编辑、审阅与批准、修订记录 |
| Library | 把本地知识库变成可检索、可回查的证据层 | Markdown 知识库、Evidence Search、对照阅读、Paper Universe、Citation 跳转 |
| Research | 把一个问题推进到可验证的结论 | Research Context、Research Agent、研究历程、实验树与运行记录、Writing |
| 能力层 | 提供模型、解析、运行与导出能力 | 本地 GGUF / 本地服务 / 云端模型、PDF 解析、受控进程、快照、Pandoc / XeLaTeX、外部应用 |
| 存储层 | 本地优先，原始材料与来源不失真 | Markdown 正本、PDF 原件、内容寻址对象、可重建索引、运行日志与指标、历史版本 |

上层只通过领域接口调用下层。Library 与 Research 交换的是带来源和版本的证据、对象引用及提案，不共享界面状态，也不直接互相写数据库。

## Library：知识库与证据层

### 本地 Markdown 知识库，不是聊天附件

`论文精读/`、`研究概念/`、`研究想法/`、`实验与基准/`、`论文写作/`、`收件箱/` 里的 Markdown 直接就是知识库正本。ResearchDesk 读取并保留原有 frontmatter、双链与同路径的 PDF 配对，不要求迁移到专有数据库；阅读状态、年份、venue、领域标签和所属课题都能参与筛选与检索。

<img src="assets/showcase/library.png" alt="本地知识库的 Evidence Search：左侧筛选、跨论文与笔记检索、右侧命中原因和元数据" width="100%">

### Evidence Search：先找证据，再看来源

在 **Evidence Search** 中按标题、正文或笔记搜索，可以查看每条结果的命中原因，再把若干结果组成带出处的综述草稿。论文只存一份；加入课题只建立关联，不复制文件。

### 对照阅读与引用定位

**阅读**保留原页与译文两栏；点击回答中的引用，左侧标出对应论断，右侧在对应版本 PDF 中打开并高亮摘录。页面、区块和出处版本分开保存；只存在题录时，不会伪造摘录高亮。

<img src="assets/showcase/evidence.png" alt="回答中的论断与 HNSW 原文摘录左右对照" width="100%">

### Paper Universe：把引用、相似和演进分开

普通论文图谱常把引用、相似度和推荐混在一起。ResearchDesk 为每条边保存证据类型：成对摘录支持的扩展或适配才画方向箭头；文献表命中、单侧原文线索、报告链接和主题相似各有标签。

<img src="assets/showcase/universe.png" alt="公开向量检索样例的本地论文关系图" width="100%">

在对话中也可以展开局部脉络。NSG 与 HNSW 可以比较建图机制，但不能推成继承；ACORN 在摘要中明确基于 HNSW 做带过滤条件的检索，才有依据连成方法扩展。

<img src="assets/showcase/conversation.png" alt="对话里的局部论文分支：HNSW 到 NSG 的对照、HNSW 到 ACORN 的扩展" width="100%">

Citations 视图只回答引用关系：左侧查看本文引用了谁，右侧查看本地库谁引用了本文，页码直接定位到文献表。

<details>
<summary>查看本地引文页</summary>

<img src="assets/showcase/citations.png" alt="HNSW 的本地参考文献和引用论文，带 PDF 页码" width="100%">
</details>

## Research：Agent 推进，人校准

<img src="assets/showcase/collaboration-editorial.png" alt="研舟 ResearchDesk 研究循环：Agent 推进，人校准；每次修订写回同一个 Research Context" width="100%">

**Agent 是研究的主要推进者。** 它读本地资料与论文原文，整理 Research Context，提出可证伪的假设、实验或代码改动，分析失败和指标，再起草笔记与章节。人的领域判断在关键处进入：补充目标、指出证据缺口、修正方向、在运行或外发前确认范围。人的反馈会进入下一轮 Research Context，而不是留在一条聊天记录里。

### Research Context：课题的活记忆

一个课题可以从雏形开始，不必先填完所有问题、方案和指标。**Research Context** 把当前方向、文献依据、固定参数、数据切分、评测口径和人的反馈放在同一条持续更新的上下文里。

- 方向是暂定的：在脉络图上 `Pin`、`Exclude`、修改解读或补充研究重点，确认后按课题生效。
- 有证据时可以重开路线：例如先排除 ACORN，后续出现反证再把它恢复为重点；上一版可以恢复到预览，再通过一次明确的点击应用。
- 上下文可查看：应用前看拟变化，应用后看到 Agent 实际收到的约束；原始摘录、路径和内部 ID 不进入方向摘要。
- 约束一直在场：每次课题请求都会使用当前的 Research Context 与已核对的材料，而不是靠反复粘贴提示词。

<img src="assets/showcase/direction.png" alt="在脉络图上把 ACORN 从排除改为固定重点的审阅界面" width="100%">

<details>
<summary>查看 Research Context 编辑界面</summary>

<img src="assets/showcase/harness.png" alt="课题的 Research Context 编辑与交付预览" width="100%">
</details>

### Research Agent、研究历程与实验

- **Research Agent**：对话中区分作者原文证据、AI 解读与人的批注；多篇论文给出类型化关系，方向变更和文件修改先生成可审阅的提案。
- **研究历程**：记录问题、失败点、人的干预和下一步判断，不把一次失败当成供品式结论。
- **Lab**：实验树保留父节点、源码快照、运行环境和协议，区分本地验证与远端正式；非零退出不产生“有效结果”。失败运行保留日志和退出码，可以记录人工转向条件。

<img src="assets/showcase/trajectory.png" alt="Agent 研究历程：失败原因、下一步验证条件和人的转向入口" width="100%">

### Writing

章节编辑、引用选择器、证据段落与图件、PDF 编译预览和导出；插入的证据带可迁移的来源标记，点击可以回查原 PDF 或某次运行。

<details>
<summary>查看论文轨迹与证据面板</summary>

<img src="assets/showcase/paper-trail.png" alt="论文轨迹面板展示对应关系、依据与来源" width="100%">
</details>

## 模型、工具与边界

模型路由可以分别配置本地托管 GGUF、已有本地接口与云端兼容服务，翻译、问答、研究、代码和写作可选不同模型；每次云端发送前展示目标与材料范围。

文件交付不把用户锁在软件里。代码、笔记、工程目录和 PDF 可以选择任意兼容的本机应用打开，按文件类型记住选择但不更改 Windows 关联；脚本不会通过默认关联被静默执行。受控进程、文件变更与外发都保留逐次核对和取消路径。

<p align="center"><img src="assets/showcase/open-with.png" alt="按文件类型选择外部应用，路径已隐去" width="520"></p>

## 下载与构建

- [Windows x64 v0.1.0](https://github.com/RainyTom/ResearchDesk-Desktop/releases/tag/v0.1.0)：解压后运行 `research-desk.exe`，保留同目录运行库。论坛上自动生成的源码压缩包不是可运行程序。
- 在「设置 → 关于」查看当前版本、手动检查更新。开启每日提醒后，应用运行时每天查询一次公开 GitHub Release；发现新版只提示，不自动下载或安装。
- 用户数据与数据库默认保存在本机应用数据目录；研究资料不随安装包分发。安装包不包含研舟自研的微调翻译云服务及模型权重。已用 Markdown 记录的论文精读、概念、想法、实验方案与稿件可以直接作为知识库打开。

<img src="assets/showcase/updates.png" alt="设置 → 关于：版本、手动检查更新与可选的每日提醒" width="100%">

<details>
<summary>从源码构建</summary>

要求 Windows x64、MSVC 工具链、Windows SDK、Rust ≥ 1.95。准备运行库需要联网并校验固定版本依赖；论文编译可另装 Pandoc / MiKTeX。

```powershell
cargo run --locked -p xtask -- prepare
cargo build --locked --release -p research-desk
cargo run --locked -p xtask -- bundle
```

输出目录和 ZIP 路径在最后一条命令末尾。
</details>

**许可**：保留所有权利，供个人科研使用。仓库可见不构成通用开源许可；随包第三方组件适用各自许可证，位于分发包的 `licenses/`。
