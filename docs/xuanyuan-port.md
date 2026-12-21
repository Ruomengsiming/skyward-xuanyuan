# 小米 15 Ultra（`xuanyuan`）适配说明

本分支在上游基础上把 `devices/xuanyuan.toml` 适配到 **HyperOS `OS4.0.5.0.XOACNXM`（Android 17）**，
并在其上内置了 **Magisk（Stable + Alpha 双通道）与 SukiSU** 两套 root 工具链。二者都作用于同一个
`init_boot` 分区，**互斥**：同一时刻只能有一个生效，装一个会替换掉另一个（见 §6）。本文记录设备侧的
事实与操作步骤；GitHub CI 如何自动产出镜像见 §8。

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
| `init_boot_a` | 8 388 608 | 通用 ramdisk，**Magisk/SukiSU 打补丁的目标** |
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

`devices/xuanyuan.toml` 改了七处，都是在这台设备上量出来、不写进文件就会丢的事实：

| 段 | 改了什么 |
| --- | --- |
| `[stock]` | 从上游的 `OS3.0.314.0.WOACNXM` 更新到 `OS4.0.5.0.XOACNXM`——版本号、原厂全量更新包地址、以及该包里 recovery 分区的 SHA-256。打包器要用这份原厂镜像作为基底，版本不对会拒绝或产出与设备不匹配的镜像 |
| `[modules].load` | 新增 `stm_st54se_gpio`、`stm_nfc_i2c`（安全元件）；`synaptics_tcm2`（触摸）上游已有。少了这两个模块，user 0 的 CE 打不开，见 [SKILL.md](../.mimocode/skills/xuanyuan-recovery/SKILL.md) |
| `[[owners]]` | `/dev/st54spi_gpio` 交给 `system:system 0o660`——安全元件的服务以 system 运行，而节点默认是 root 独占 |
| `[wlan]` | 只加载 `qca_cld3_peach_v2`：本机芯片枚举为 ver 0x2，ver 0x1 的驱动会自己拒绝并让 WLAN 整体放弃。`firmware` 里两个 Peach 目录的配置与 MAC 都给出，因为加载器按各驱动自己的名字要 |
| `[modem]` | 新增：remoteproc 名（`4080000.remoteproc-mss`）、固件分区（`modemfirmware_a`）、`rmt_storage` / `tftp_server`、要加载的 rmnet 模块 |
| `[charging]` | 新增：`input_current_limit = 900000`（recovery 里端口起始只给 100 mA） |
| `[haptics]` | 新增：共振频率节点与两档强度 |

其余（屏幕、触摸段本身、开机后脚本等）沿用上游。每一段在文件里都有行内注释写「为什么」，
改配置时先读注释，不要凭参数名猜。

## 4. 先备份，再刷机

刷机前**必须**备份，尤其是 `init_boot_a`（Magisk/SukiSU 会改写它）。建议至少备份：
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

镜像按**整分区**尺寸产出，直接刷分区即可。产物名含版本号前缀（如 `skyward-v0.6.2-xuanyuan-...img`，
见 [build.md](build.md#4-打包镜像)），以下用 `<镜像>` 代指：

```bash
adb reboot bootloader
fastboot flash recovery_a <镜像>.img
fastboot reboot recovery
```

注意事项：

- 设备需**已解锁**（`verifiedbootstate` 为 orange）。未解锁的机器刷入后会被拒绝启动。
- 不要刷比当前**回滚索引**更旧的镜像，bootloader 会以 rollback 拒绝。
- 刷完进 recovery 后，「高级」页里有 **Magisk** 与 **SukiSU** 两个入口（同页）。

## 6. 装 Magisk / SukiSU：这一步会改 init_boot

在 recovery 里，**Magisk** 页与 **SukiSU** 页各自管理一种 root 方案，但**都写当前槽的
`init_boot`**，所以二者**互斥**，同一时刻只能有一个生效：

- **Magisk** 页「一键安装」折出子菜单（Stable / Alpha / 从存储选 zip），选后**滑动确认**才执行：
  它读当前槽的 `init_boot`、用 recovery 自带的 `boot_patch.sh` 打补丁、再写回同一分区。
  若当前 `init_boot` 已不是原厂（例如 SukiSU 已生效），安装会**拒绝**，防止在已改过的镜像上叠加第二层补丁。
- **SukiSU** 页「安装 SukiSU」把 recovery 携带的**预烘焙镜像**（由原厂 `init_boot` 打补丁而来）写回
  当前槽 `init_boot`，是**干净替换**：会把 Magisk 的补丁整个换掉，不会叠加。安装前做**内核精确匹配**，
  设备 `uname -r` 与镜像构建时的内核不一致会拒绝刷入。

所以「Magisk → SukiSU」直接装 SukiSU 即可（干净替换）；「SukiSU → Magisk」要先在 SukiSU 页「移除
SukiSU」写回原厂镜像（或刷回第 4 节的备份），再装 Magisk。

这一步**改写引导分区**，所以：

- 先按第 4 节备份 `init_boot_a`；
- 想退回原厂，直接把备份刷回：`fastboot flash init_boot_a <备份>.img`。

打补丁的目标与原理见 [magisk.md](magisk.md#3-安装目标init_boot) 与
[sukisu.md](sukisu.md#3-打包与安装目标)。

## 7. 在 recovery 里管理 root 与模块

「高级」页的两个入口能做的事（细节见 [magisk.md](magisk.md#4-界面上能做什么) 与
[sukisu.md](sukisu.md#5-界面上能做什么)）：

- **状态**：Magisk 页显示已装版本或"未安装"；SukiSU 页显示镜像适配内核 / 本机内核 / 校验结果。
  状态行不再是可点的入口，直接展示。
- **模块**：两个页面共用同一套模块列表（`/data/adb/modules`），每行一个**开关**（开/关，读写 `disable` 标记）
  与行尾一个 **⊗ 删除钮**。点 ⊗ **折出子菜单**（模块名 + "下次启动移除" + **滑动确认**），
  **滑动确认才真正标记移除**——不会单击即删。Magisk 下次启动才真正移除该模块。
- **互斥提示**：Magisk 页在 SukiSU 已生效时，把一键安装的滑钮**灰显**（`sukisu_in`），从界面上就
  阻止"已打补丁的 init_boot 上再叠一层"。
- **检查更新**：两个页面各有一个检查更新入口，查官方 channel / release，只报告版本，不自动下载。

## 8. 与系统的关系

- 本分支的 recovery 与系统**并存**：系统更新写的是另一槽的 `boot`/`init_boot`/`vendor_boot` 等，
  不改 `recovery`。系统更新后如果 Magisk/SukiSU 失效，通常是更新把 `init_boot` 换掉了，
  重新在页面里安装一次即可。
- 若设备上还装着别的 root 方案（其他 Magisk 发行版、内核模块类方案），不要同时启用。

## 9. GitHub CI 自动产出

推送到任意分支后，GitHub Actions 会自动构建并**上传本设备的 recovery 镜像**（zip + SHA256SUMS），
不需要本地手工构建。见 [build.md](build.md#8-ci-自动产出) 的完整说明。要点：

- **触发**：`push` 到任意分支（`build.yml` 的 `branches: ["**"]`）或打 `v*` tag；`recovery` job 对
  `devices/*.toml` 里每个设备跑一次，`xuanyuan` 在内。
- **门槛**：`check` job 先跑 `cargo clippy --locked -D warnings`（host 与 android 两侧）+ 
  `cargo test --locked --workspace`，任何警告/失败都会让 CI 红，不产出镜像。
- **产物**：`recovery` job 用 `skyward-pack` 从原厂更新包取 `stock/recovery.img`（缓存），再带
  `--magisk-dir` / `--magisk-alpha-dir` / `--sukisu-dir` 打包并上传 zip artifact。
- **匿名**：CI 的打包命令**不烤入 token**——产物里的 update 检查是匿名的（更新检查失败会优雅降级），
  与本机 `_andrel_token.sh` 的"带 token 构建"分工不同。token 永不进入 CI 或仓库（见
  [privacy.md](privacy.md)）。
- **发布**：打 `v*` 的 **tag** 时，`release` job 用 `gh release create` 发 zip + SHA256SUMS。
- **已实跑**：`52b649c` 推送触发的 run `50300102435` 全绿，`Recovery for xuanyuan` 产出
  `skyward-52b649c-xuanyuan-OS4.0.5.0.XOACNXM.zip`（104857600 字节镜像，见
  [verification.md](verification.md#6-ci-实跑本次推送)）。
