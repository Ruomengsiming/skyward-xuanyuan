# 发布前审计

本仓库在推送前做过一次敏感信息审计。本文记录查了什么、移除了什么、保留了什么以及为什么。

## 1. 查了什么

审计针对"会进入提交的文件"（已跟踪文件 + 未被 `.gitignore` 排除的未跟踪文件），查找：

- 本机绝对路径：`C:\Users\…`、`/home/<user>/…`、`/mnt/c/…`、项目所在盘符路径
- 备份目录与刷机资料目录
- 设备序列号、机型内部编号
- 令牌与凭据：`GITHUB_TOKEN`、`x-access-token`、`.env*`、私钥
- 会被当作二进制提交的产物：`*.img`、`*.zip`、`*.ko`、`*.so`、`*.apk`

## 2. 移除或排除的内容

| 内容 | 处理 |
| --- | --- |
| 构建产物 `out/`（3 个镜像，其中一个 100 MiB） | 加入 `.gitignore`，不提交 |
| 本地下载/中间目录 `stock/`、`tools/` | 加入 `.gitignore`，不提交 |
| 编译缓存 `target/` | 上游已排除 |
| 会话脚本、备份清单、真机日志 | 都在仓库之外，未纳入 |

**审计结果：在已跟踪与待提交文件中，没有发现本机绝对路径、设备序列号、令牌或私钥。**

## 3. 有意保留的内容及理由

| 内容 | 为什么保留 |
| --- | --- |
| `devices/xuanyuan.toml` 的 `[stock]` 段：原厂版本号、全量更新包地址、recovery 分区 SHA-256 | 这是**公开的固件信息**（厂商更新服务器），且打包器必须用它核对基底镜像。上游对其它机型同样保留这些值 |
| 上游测试夹具中的机型号（`crates/skyward-programs/tests/described/xuanyuan/…`） | 上游既有文件，非本分支添加，也不构成个人信息 |
| 分区名称与容量（见 [xuanyuan-port.md](xuanyuan-port.md#2-分区)） | 同一固件版本下所有同型号机器一致，属于固件事实而非个人标识 |
| `devices/xuanyuan/magisk/` 与 `devices/xuanyuan/magisk-alpha/` 的 Magisk 工具二进制 | 本分支**内置**的保底工具，派生自 Magisk 项目（GPL-2.0），见第 4 节 |
| `devices/xuanyuan/sukisu/` 的 SukiSU 预烘焙镜像（`sukisu_patched_boot.img`、`stock_init_boot.img`） | 本分支**预烘焙**的镜像，派生自 SukiSU-Nova v3.0.0（GPL-2.0）与本机原厂 `init_boot`，见第 4 节；随仓库提交 |

## 4. 二进制与许可

- **Magisk 工具随仓库提交**：`devices/xuanyuan/magisk/`（Stable）与
  `devices/xuanyuan/magisk-alpha/`（Alpha）里的 `magiskboot`、`magiskinit`、`magisk`、`init-ld`、
  `boot_patch.sh`、`util_functions.sh`、`stub.apk` 派生自 Magisk 项目，按其许可（GPL-2.0）分发。
  它们不是本仓库的产物，但 `devices/xuanyuan/` 整体随仓库提交，也不构成个人信息。
- **SukiSU 预烘焙镜像随仓库提交**：`devices/xuanyuan/sukisu/` 里的 `sukisu_patched_boot.img` 与
  `stock_init_boot.img` 派生自 SukiSU-Nova v3.0.0（GPL-2.0）与本机原厂 `init_boot`，同样随
  `devices/xuanyuan/` 提交，也不构成个人信息。
- 本仓库代码与上游一致，采用 **AGPL-3.0-or-later**（见 [LICENSE](../LICENSE)）。
- 若要分发打好的 recovery 镜像，请用 GitHub Release 附上（仓库单文件上限 100 MiB，
  而镜像正好是 100 MiB），并遵守 AGPL 的源码提供义务。

## 5. 复现这次审计

```bash
cd <repo>
PATTERNS='C:\\Users|/home/[a-z]|/mnt/[a-z]/|手机刷机|GITHUB_TOKEN|x-access-token|BEGIN (RSA|OPENSSH) PRIVATE KEY'
git grep -n -I -E "$PATTERNS" -- . ':!Cargo.lock'
git ls-files --others --exclude-standard -z | xargs -0 grep -l -I -E "$PATTERNS"
git ls-files --others --exclude-standard | grep -E '\.(img|zip|ko|so|apk)$'
```

> 第三条会命中 `devices/xuanyuan/**/stub.apk`（**有意随仓库提交**的 Magisk 工具）与
> `devices/xuanyuan/sukisu/*.img`（**有意随仓库提交**的 SukiSU 预烘焙镜像，见第 3、4 节），
> 都不是泄漏。其余两条应当没有输出。

三条命令中除上述有意保留项外都应当没有输出。若之后新增了设备相关文件，请重跑一次。
