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

已构建并**刷入真机验证**（见 §5）。核对结果：

- recovery 二进制 `target/aarch64-linux-android/release/skyward` = **11 124 216 字节**；
- 镜像 `skyward-v0.6.2-xuanyuan-OS4.0.5.0.XOACNXM.img` = **104 857 600 字节**（正好等于 recovery
  分区容量），sha256 `9e83191cbdef3cc9c0ee1444257a5e155e5ce699b9784b5369e0da51d07209a8`；
- zip 镜像 104 857 788 字节，sha256 `bb75b6a0422a1d84f8b59a5c1f2ec36b7c645d76c79f5424a8e342e04027561f`；
- `skyward-pack list` 能看到 `system/bin/magisk/`、`system/bin/magisk-alpha/` 下的工具，
  且 `skyward-pack cat … system/bin/magisk/magisk` 与 `devices/xuanyuan/magisk/magisk` 一致。

## 4. 静态检查

与 CI 的 `check` 门槛一致，三项都已通过（本机，`--locked`）：

```
cargo clippy --locked --workspace --all-targets -- -D warnings                                       → 通过
cargo test --locked --workspace                                                                       → 通过
cargo ndk -t arm64-v8a --platform 30 clippy --locked --workspace --all-targets -- -D warnings         → 通过
```

> 第 3 条（手机端 clippy）最初报 `clippy::type_complexity`：`read_magisk` 返回一个内联的五元组
> （`crates/skyward/src/ui.rs`）。CI 用 `-D warnings` 会把它当错误，因此 CI 的 `check` 会挂。
> 修复：该函数改返回 `skyward_ui::app::MagiskRead`（已有的类型别名，`crates/skyward-ui/src/app/magisk.rs`
> 定义），不再展开元组。**这是让 CI 通过的必要改动**。

## 5. 真机验证（build #5）

镜像 `skyward-v0.6.2-xuanyuan-OS4.0.5.0.XOACNXM.img`（sha256 `9e83191c…`）刷入 `recovery_a` + `recovery_b`
（`fastboot` 回报 OKAY），随后重启进 recovery。真机读取：

- `/system/bin/recovery`（recovery 本体）= **11 124 216 字节**，与构建产物一致；
- `/data/adb/modules` 下 **3 个模块**（CRecordEvolution / yukizygisk / zygisk_vector）都在，
  `disable` 与 `remove` 标记均**无**；
- `/data/adb/ksu` 存在、`/data/adb/magisk` **不存在**——**互斥完好**（当前 root 由 KernelSU/SukiSU 达成）。

> 早期一次误报：脚本把 `adb` 的 `Permission denied` 误读成"0 模块"，实际是权限不足，模块都在。
> 结论以设备实际输出为准。

另外四项真机结论：

- **开机第一帧曾被充电代码挡住 92.8 秒，`b3c9758` 已修。** `bring_up` 的最后一步是
  `charging::start`，它把**第一次** raise 跑在调用线程上；raise 投票后端口电流没过阈值，就进
  `GAUGE` 观测，本机实测耗掉 92.8 秒。日志时间线（kernel 启动为 0）：`recovery up` 3.06 s、
  `omapi: eSE1 is connected` 8.90 s、`charging: charging: ...` 101.67 s、
  **`the pages speak ...` 101.75 s**、`charging again` 146.60 s（第二次本来就在自己的线程上）。
  同期 adb 10.9 s 就绪，所以电脑看着活着、屏幕却停在米标。两次 raise 改到同一线程后，真机观察是
  **adb 一连上界面就出**，米标不再停留。这**只解决开机卡顿，充电本身仍未改善**，见
  [STATUS.md](STATUS.md) P3。
- **隐藏网络能自动连上，但第一次扫描会撞上还在跑的普通扫描。** `wlan` 的 `SCAN` 撞上
  `FAIL-BUSY` 时结果被丢弃，隐藏 AP 不在结果里（无 ssid 的扫描结果里本来就没有它），此后
  不再有 ssid-scan，必须进一次 WLAN 页才会再扫。修法是 `pending: bool`：`SCAN` 失败置位，
  `read_scan` 末尾若 `pending && !named.is_empty()` 就补发一次。修后真机全程无人操作：
  `[21.263] joined ImmortalWrt, which is kept`、`[25.366] wlan0 has 192.168.18.141`、
  `[25.524] reaches the internet`。
- **模块「消失」的真因是 `remove` 标记，不是脚本删的。** 那 3 个模块此前都带 `remove=YES`，
  启动进 Android 时 `ksud` 按标记真删（标准行为）。当时的「0 个模块」来自非 root shell：
  `[ -d ]` 遇 `Permission denied` 返回 false，被误读成目录不存在。判定目录存在性要用 root
  （recovery 下 adb 即 root）。
- **安全元件三项模块 + `[[owners]]` 已在真机验证。** recovery 加载 `stm_st54se_gpio` 与
  `stm_nfc_i2c`、并把 `/dev/st54spi_gpio` 配成 `system:system 0o660` 之后，
  `omapi: eSE1 is connected (init)` 出现，`weaver` 读到 `128 slots`、`keys 16 bytes`，
  `/data` 的 DE 挂上（`/dev/block/dm-9 holds f2fs at /data`）。少这两项时 `secure_element`
  start 被拒 `error 1`、`weaver` 回 `DEAD_OBJECT`，user 0 的 CE 打不开。

## 6. CI 实跑（本次推送）

推送 `52b649c` 后，GitHub Actions run `50300102435` 全部 job 绿：

- `Lint and test`（= §4 的三项门槛）**success**；
- `Recovery for xuanyuan` **success**，日志：
  `wrote out/skyward-52b649c-xuanyuan-OS4.0.5.0.XOACNXM.img (0 bytes kernel, 59479494 bytes ramdisk, 104857600 bytes in all)`；
- 上传 artifact `skyward-52b649c-xuanyuan-OS4.0.5.0.XOACNXM.zip`（51.04 MiB，明显大于未带工具的机型
  42–44 MiB，符合内置 Magisk+SukiSU 的体积）。

对比：**未修复 `type_complexity` 的 `cd1b770`，其 run 的 `Lint and test` 是 `failure`**——正是 §4
记录的那个 android clippy 错误。`52b649c` 的 success 证明修复有效。

## 尚未验证的部分

1. **Magisk/SukiSU 的完整 round-trip**：`boot_patch.sh` 对真实 `init_boot_a` 打补丁写回、以及
   SukiSU 预烘焙镜像写回后设备是否如预期启动，尚未用真机做「安装 → 重启 → 确认生效 → 移除 →
   确认还原」。目前真机验证的是 recovery 页面行为与模块/互斥状态（§5），不是 `init_boot` 被改写后
   的系统侧表现。
2. **其他固件版本**：只针对 `OS4.0.5.0.XOACNXM` 与其内核 `6.6.118` 验证过。
3. **在线更新 Magisk 本体**：页面能查 channel 是否有更新，但下载并重新打补丁尚未实现。
4. **CI 产物的实跑**：已完成，见 §6（run `50300102435` 全绿，`xuanyuan` 镜像与 artifact 已产出）。

复现以上结论所需的命令见 [build.md](build.md#5-校验产物) 与
[build.md](build.md#6-质量门禁)。
