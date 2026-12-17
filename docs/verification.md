# 验证记录

本文只写**实际跑过**的东西，以及它证明了什么、没证明什么。日期 2026-12-18，设备
小米 15 Ultra（`xuanyuan`），系统 `OS4.0.5.0.XOACNXM`。

## 1. 单元测试

| 范围 | 结果 |
| --- | --- |
| `skyward-bootimg` | 10 项通过（其中 2 项需要真实镜像，默认 `ignored`） |
| `skyward-ui`（Magisk 页面） | 4 项通过：进入页面、读取后检查更新、模块开关、模块删除按钮 |
| `skyward-ui`（SukiSU 页面） | 4 项通过：进入页面、读取后检查更新、内核匹配/不匹配 |
| `skyward-net`（Magisk channel） | 1 项通过：channel 文件给出最新版本并按版本号比较新旧 |
| `skyward-net`（SukiSU releases） | 1 项通过：最新 release 按版本号判定比镜像构建版本新 |
| `skyward`（Magisk 核心） | 1 项通过：拒绝越界模块名 |
| `skyward`（SukiSU 核心） | 3 项通过：内核匹配、拒绝其它内核、按槽命名 init_boot |
| 全工作区 | `cargo test --locked --workspace` 通过（`TEST_EXIT=0`） |

> 说明：`cargo build --locked --workspace` 与 `cargo test --locked --workspace` 均通过，
> 构建脚本对 15 个语言文件与 `en.toml` 的键集一致性校验也随之通过。

覆盖的关键行为：

- Magisk 页：进入产出 `ReadMagisk`；读取后「检查更新」产出 `CheckMagisk`；模块开关产出
  `MagiskEnabled { id, enabled }`。
- SukiSU 页：进入产出 `ReadSukiSU`；「检查更新」产出 `CheckSukiSU`，回报后状态变为
  `SukiSUCheck::Answered`；内核不匹配时 `kernel_matches()` 为假。
- Magisk 核心：`set_enabled`/`mark_remove` 对空名、含 `/`、`\`、`..` 的模块名一律拒绝。
- SukiSU 核心：`init_boot(slot)` 按槽命名；内核精确匹配才接受镜像。
- Magisk channel：解析 `magisk-files` 的 `stable.json`，按 version code 判定是否更新。
- SukiSU releases：按点分版本号比较，判定 `SukiSU-Nova` 的最新 release 比镜像构建版本新。
- vendor_boot v3/v4 的 round-trip：不加改动时**写回与原镜像逐字节一致**（沿用早期验证）。

## 2. 真实镜像 round-trip（沿用早期验证）

用设备备份出来的原厂 `vendor_boot_a.img`（100 663 296 字节）跑 ignored 测试：

| 项 | 值 |
| --- | --- |
| header | v4，`page_size` 4096，`header_size` 2128 |
| vendor ramdisk | 36 199 845 字节 |
| DTB | 4 113 008 字节 |
| 解析后的 ramdisk 条目 | 439 |
| 不修改写回 | 与原始前缀**逐字节一致** |

> 这一项说明 `skyward-bootimg` 对真实 vendor_boot 的读写无副作用；Magisk 用的是 `init_boot`，
> 其真实镜像 round-trip 见"尚未验证的部分"。

## 3. 镜像打包校验

Magisk 双通道工具已随仓库提供（`devices/xuanyuan/{magisk,magisk-alpha}/`），但**尚未用 NDK
构建并打包出含 Magisk 的 recovery 镜像**。待构建后按 [build.md](build.md#5-校验产物) 核对：

- `skyward-pack list` 能看到 `system/bin/magisk/` 与 `system/bin/magisk-alpha/` 下的 7 个文件；
- `skyward-pack cat … system/bin/magisk/magisk | sha256sum` 与
  `sha256sum devices/xuanyuan/magisk/magisk` 一致。

## 4. 静态检查

```
ndk cargo build --locked --workspace --target aarch64-linux-android                          → 通过（本机）
cargo clippy --locked --workspace --all-targets -- -D warnings                          → 通过（本机）
ndk cargo clippy --locked --workspace --all-targets --target aarch64-linux-android -- -D warnings → 通过（本机）
```

`ndk` 是 [build.md](build.md#3-构建) 里定义的环境函数，给 cargo 传带连字符的
`CC_aarch64-linux-android` 等变量。

## 尚未验证的部分

1. **刷入后的界面行为**：recovery 镜像尚未刷入，Magisk 与 SukiSU 页面在真机上的表现都没有实测。
2. **`init_boot` 真实镜像的 `boot_patch.sh` round-trip**：`install_one_click` 对真实 `init_boot_a`
   打补丁并写回，是否与 Magisk 官方预期一致，尚未用真实镜像验证。
3. **SukiSU 预烘焙镜像的 round-trip**：`sukisu_patched_boot.img` 写回 `init_boot_a` 后设备是否
   如预期启动，以及「卸载写回原厂」是否干净、内核判别是否真的拒绝不匹配的刷入，均尚未用真机验证。
4. **真机 Magisk 安装**：设备当前 root 由之前装入的 KernelSU 发行版（SukiSU）达成并持久化，
   本分支的 Magisk 是**源码树改动**，不重做设备侧；两者切换/共存未实测。
5. **其他固件版本**：只针对 `OS4.0.5.0.XOACNXM` 与其内核 `6.6.118` 验证过。
6. **在线更新 Magisk 本体**：页面能查 channel 是否有更新，但下载并重新打补丁尚未实现。
7. **与 Magisk 的强制互斥**：已实现（Magisk 侧）——`install_one_click` 前置校验当前 `init_boot`
   必须是原厂（与 SukiSU 携带的原厂镜像逐字节比较；无原厂参照时看 `/data/adb/ksu` 标记），否则
   拒绝；SukiSU 安装是干净替换，不拦。详见 [magisk.md](magisk.md#5-风险与回退)。
8. **Magisk 模块「删除」入口**：已补上——模块行尾「−」钮产出 `Action::MagiskRemove(i)`
   （行 `Trail::SwitchRemove` 在 pages.rs:600，圆钮 hit 在 :609），删除模块现在可达。

复现以上结论所需的命令见 [build.md](build.md#5-校验产物) 与
[build.md](build.md#6-质量门禁)。
