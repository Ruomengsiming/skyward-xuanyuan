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
| KernelSU 模块二进制 `kernelsu.ko` | 不随仓库分发，见第 4 节 |
| 会话脚本、备份清单、真机日志 | 都在仓库之外，未纳入 |

**审计结果：在已跟踪与待提交文件中，没有发现本机绝对路径、设备序列号、令牌或私钥。**

## 3. 有意保留的内容及理由

| 内容 | 为什么保留 |
| --- | --- |
| `devices/xuanyuan.toml` 的 `[stock]` 段：原厂版本号、全量更新包地址、recovery 分区 SHA-256 | 这是**公开的固件信息**（厂商更新服务器），且打包器必须用它核对基底镜像。上游对其它机型同样保留这些值 |
| 上游测试夹具中的机型号（`crates/skyward-programs/tests/described/xuanyuan/…`） | 上游既有文件，非本分支添加，也不构成个人信息 |
| 分区名称与容量（见 [xuanyuan-port.md](xuanyuan-port.md#2-分区)） | 同一固件版本下所有同型号机器一致，属于固件事实而非个人标识 |

## 4. 二进制与许可

- **不分发 `kernelsu.ko`**：它派生自 KernelSU 源码，应按 KernelSU 的说明在本地构建（见
  [kernelsu.md](kernelsu.md#2-模块从哪来)）。本仓库只提供构建与注入的工具链。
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

三条命令都应当没有输出。若之后新增了设备相关文件，请重跑一次。
