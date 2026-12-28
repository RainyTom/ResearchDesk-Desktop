// Independent questions authored from the public PDFs named by stem.
// Tuple: (id, query, pdf stem, one-based physical PDF pages of main support).

pub(super) const LABELS: &[(&str, &str, &str, &[u32])] = &[
    // S3 motivation: length-scale layers + fixed connections per element.
    (
        "hnsw-en-1",
        "Why does separating HNSW links by their characteristic length into layers, while keeping the number of connections per element bounded, avoid the hub-degree growth that makes flat NSW routing polylogarithmic?",
        "HNSW",
        &[3],
    ),
    // S3-S4 neighbor heuristic vs relative-neighborhood idea; S4.1 clustered-data effect.
    (
        "hnsw-zh-2",
        "HNSW 的邻居选择启发式如何利用候选点之间的距离来维持全局连通性，为什么它在聚类数据和高召回要求下比只连接最近邻更有优势？",
        "HNSW",
        &[4, 6],
    ),
    // S4-S5 oracle-partition ideal; predicate-subgraph traversal emulates it.
    (
        "acorn-en-1",
        "How can ACORN-γ search a predicate subgraph so that it behaves like an HNSW index built only for that predicate, even though no such per-predicate index is ever built?",
        "ACORN",
        &[4],
    ),
    // S5.2 expanded candidates + predicate-agnostic compression; false-prune case and two-hop recovery.
    (
        "acorn-zh-2",
        "为什么 HNSW 基于相对邻居图的剪枝会误删那些通往同谓词节点的边，而 ACORN-γ 的谓词无关扩展与压缩如何改用近邻保留加两跳恢复来避免这种误剪？",
        "ACORN",
        &[5, 6],
    ),
    // S3.3 recursive MRNG rule vs RNG, and monotonic-search-network consequence.
    (
        "nsg-en-1",
        "Why does MRNG keep some directed edges that RNG pruning would discard, and how does that recursive choice still guarantee a monotonic path to every destination?",
        "NSG",
        &[6],
    ),
    // S3.5 construction steps: medoid entry, search-collect-select, degree cap, DFS reachability.
    (
        "nsg-zh-2",
        "NSG 从近似 kNN 图出发时，如何借助固定导航节点上的搜索收集候选、用边选择限制出度，再以深度优先树补齐可达性，从而同时压低路径长度与索引规模？",
        "NSG",
        &[7, 8],
    ),
    // S3.1 boundary misses; S3.2.2 closure copies with representative-cluster selection.
    (
        "spann-en-1",
        "How does SPANN decide which boundary vectors to copy into several posting lists, and how does its representative-selection rule keep those copies in dissimilar lists instead of near-duplicate ones?",
        "SPANN",
        &[3, 5],
    ),
    // S4.2.1 equal-memory setup and recall-latency comparison on three billion-scale sets.
    (
        "spann-zh-2",
        "在相同导航内存预算下与 DiskANN 对比时，SPANN 在 SIFT1B、SPACEV1B 与 DEEP1B 三个十亿级数据集上的召回与延迟表现有什么共同特点？",
        "SPANN",
        &[6, 7],
    ),
    // S5.1 IVF list-count regime where needed probes fall as N grows; fitted time scaling.
    (
        "faiss-en-1",
        "For Faiss IVF indexes, why can the number of probed lists needed for a fixed target recall fall as the database grows when the centroid count is fixed far above the usual optimum, and what sublinear growth in database size does the fitted search-time model give?",
        "Faiss",
        &[10],
    ),
    // S5.2 graph edge-count sweep, NSG build cost, frozen graph vs HNSW incremental adds.
    (
        "faiss-zh-2",
        "Faiss 对比 HNSW 与 NSG 时，继续增加每节点边数为什么会从改善转为损害搜索表现，NSG 又在构建时长与后续增量添加上比 HNSW 多付出什么代价？",
        "Faiss",
        &[12],
    ),
    // Framework rationale: implementations as intended; same-algorithm implementations can differ.
    (
        "ann-benchmarks-en-1",
        "Why does ANN-Benchmarks take implementations on their authors' own terms instead of comparing abstract algorithm ideas, and what implementation-level choices can make two versions of the same algorithm perform differently?",
        "ANN-Benchmarks",
        &[3, 5],
    ),
    // Q4 Hamming discussion: dedicated Annoy wins on SIFT, loses on Word2Bits; splitting adaptivity.
    (
        "ann-benchmarks-zh-2",
        "为什么为 Hamming 空间专门改造的 Annoy 版本在 SIFT 上更快，却在 Word2Bits 数据集上输给通用版本，这与两种节点分裂方式对数据结构的适应性有什么关系？",
        "ANN-Benchmarks",
        &[15],
    ),
];
