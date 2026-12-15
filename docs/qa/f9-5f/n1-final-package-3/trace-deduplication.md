# N1 package 3 trace deduplication

The canonical retained trace is `k1-current-trace.log` (1,617 lines, 191,254 bytes,
SHA-256 `a64452ad6a358e706228a1516ad4b677d8bfa9bed9b7aae4e617c7546cfb25ef`).
Each removed trace was checked line-by-line as a subset of that canonical trace; no
unique trace lines were lost. The original hashes and sizes also remain in
`evidence-sha256.json`.

| Removed file | Lines | Bytes | SHA-256 |
|---|---:|---:|---|
| `l1-current-trace.log` | 1,600 | 188,813 | `5955d3f75496f0faf1d2cd000901b724c9ce708e23f47774b5d1899923b2d652` |
| `n1-current-trace.log` | 1,584 | 186,475 | `fdda95b6cff8559ab208a49a8991fd1b25a96ec01d8ca709c1ee826e58fc92a4` |
| `n1-trace.log` | 1,552 | 181,801 | `f41c31b2f7eabebb33e868c91a741b1fe0558977c9f64d786dda2dbd363d2836` |
