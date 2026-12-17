# 小米 15 Ultra（`xuanyuan`）适配说明

本分支在上游基础上把 `devices/xuanyuan.toml` 适配到 **HyperOS `OS4.0.5.0.XOACNXM`（Android 17）**，
并在其上内置了 **Magisk（Stable + Alpha 双通道）**。本文记录设备侧的事实与操作步骤。

## 1. 机型参数

| 项 | 值 |
| --- | --- |
| 代号 | `xuanyuan` |
| 机型 | Xiaomi 15 Ultra |
| 平台 | 骁龙 8 至尊版（Snapdragon 8 Elite） |
| 屏幕 | 1440 × 3200，`density = 600`（系统默认以 1080 × 2400 启动） |
| 系统 | HyperOS `OS4.0.5.0.XOACNXM`，Android 17 |
| 槽位 | A/B 双槽，本机活动槽为 `_a` |
| 内核 | `6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k` |
| KMI | `android15-6.6`，4 KiB 页 |

这是一台 **GKI 设备**：内核在 `boot`、通用 ramdisk 在 `init_boot`、vendor ramdisk 在 `vendor_boot`。
这一点对 Magisk 是决定性的——**Magisk 要打补丁的是 `init_boot`，不是 `boot`**
（见 [magisk.md](magisk.md#3-安装目标init_boot)）。

## 2. 分区

与 recovery 和 Magisk 相关的分区（容量为字节数）：

| 分区 | 容量 | 说明 |
| --- | --- | --- |
| `boot_a` | 100 663 296 | GKI 内核镜像，**无 ramdisk** |
| `init_boot_a` | 8 388 608 | 通用 ramdisk，**Magisk 打补丁的目标** |
| `vendor_boot_a` | 100 663 296 | vendor ramdisk + DTB |
| `recovery_a` | 104 857 600 | recovery 分区，本分支的镜像按此尺寸产出 |
| `dtbo_a` | 25 165 824 | 设备树 overlay |
| `vbmeta_a` | 131 072 | 校验与回滚索引 |
| `vbmeta_system_a` | 131 072 | 同上 |
| `modem_a` | 211 812 352 | 基带 |
| `bluetooth_a` | 8 388 608 | 蓝牙固件 |
| `super` | 13 421 772 800 | 动态分区容器（system/vendor/product…） |

本机型有**独立的 recovery 分区**，因此刷 Skyward 不动 `boot`，也不影响系统的正常启动。

## 3. 与上游配置的差异

`devices/xuanyuan.toml` 只改了一处：`[stock]` 段从上游的 `OS3.0.314.0.WOACNXM` 更新到
`OS4.0.5.0.XOACNXM`——版本号、原厂全量更新包地址、以及该包里 recovery 分区的 SHA-256。
打包器要用这份原厂镜像作为基底，版本不对会拒绝或产出与设备不匹配的镜像。

其余（屏幕、模块来源、触摸、开机后脚本等）沿用上游。

## 4. 先备份，再刷机

刷机前**必须**备份，尤其是 `init_boot_a`（Magisk 会改写它）。建议至少备份：
`boot_a`、`init_boot_a`、`recovery_a`、`vendor_boot_a`、`dtbo_a`、`vbmeta_a`、`vbmeta_system_a`。

在已 root 的机器上用 `dd` 逐分区取出，并核对长度与 SHA-256：

```bash
adb exec-out su -c "dd if=/dev/block/by-name/init_boot_a bs=4M" > init_boot_a.img
sha256sum init_boot_a.img
```

> 本机型**不支持 `fastboot fetch`**，所以在 fastboot 下取不出分区；要在系统内用 `dd`。

备份好之后，`recovery_a` 的 SHA-256 应当与 `devices/xuanyuan.toml` 里 `recovery` 的值一致——
一致说明设备处于**未改动的原厂状态**，可以放心在它上面构建。

## 5. 刷入

镜像按**整分区**尺寸产出，直接刷分区即可：

```bash
adb reboot bootloader
fastboot flash recovery_a skyward-xuanyuan-OS4.0.5.0.XOACNXM-magisk.img
fastboot reboot recovery
```

注意事项：

- 设备需**已解锁**（`verifiedbootstate` 为 orange）。未解锁的机器刷入后会被拒绝启动。
- 不要刷比当前**回滚索引**更旧的镜像，bootloader 会以 rollback 拒绝。
- 刷完进 recovery 后，「高级」页里有 **Magisk** 入口（与 SukiSU 同页）。

## 6. 装 Magisk：这一步会改 init_boot

在 recovery 的 **Magisk** 页点「一键安装」，它会读当前槽的 `init_boot`、用 recovery 自带的
`boot_patch.sh` 打补丁、再写回同一分区。这一步**改写引导分区**，所以：

- 先按第 4 节备份 `init_boot_a`；
- 想退回原厂，直接把备份刷回：`fastboot flash init_boot_a <备份>.img`。

打补丁的目标与原理见 [magisk.md](magisk.md#3-安装目标init_boot)。

## 7. 与系统的关系

- 本分支的 recovery 与系统**并存**：系统更新写的是另一槽的 `boot`/`init_boot`/`vendor_boot` 等，
  不改 `recovery`。系统更新后如果 Magisk 失效，通常是更新把 `init_boot` 换掉了，
  重新在页面里安装一次即可。
- 若设备上还装着别的 root 方案（其他 Magisk 发行版、内核模块类方案），不要同时启用。
