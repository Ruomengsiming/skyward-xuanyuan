# Magisk 集成设计

本文说明本分支如何在 recovery 内提供 Magisk 管理：工具从哪来、安装时写到哪里、双通道怎么选、
界面上能做什么、出错怎么退回去。

结论先放前面：**Magisk 以双通道（Stable + Alpha）内置在 recovery 的 ramdisk 里
（`system/bin/magisk/`、`system/bin/magisk-alpha/`）**，安装时把**当前槽的 `init_boot`** 用
`boot_patch.sh` 打补丁后写回原分区。GKI 设备上 Magisk 要改的 ramdisk 在 `init_boot`，不在 `boot`。

---

## 1. 约束与前提

| 项 | 值 |
| --- | --- |
| 机型 | 小米 15 Ultra（`xuanyuan`），A/B 双槽 |
| 系统 | HyperOS `OS4.0.5.0.XOACNXM`（Android 17） |
| 内核 | `6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k`，4 KiB 页 |
| 布局 | GKI：内核与 ramdisk 分居 `boot` 与 `init_boot`，vendor ramdisk 在 `vendor_boot` |
| recovery 分区 | 100 MiB（`104857600` 字节），本分支的镜像按整分区尺寸产出 |

因为 ramdisk 在 `init_boot`，Magisk 安装时打补丁的是 `init_boot_a`（或 `_b`），而不是 MIX4 那种
内核在 `boot` 的机型所打的 `boot_a`。安装路径的推导见 §3。

---

## 2. 工具从哪来

Magisk 的工具不是本仓库构建的，而是从本仓库 `devices/xuanyuan/magisk/`（Stable）与
`devices/xuanyuan/magisk-alpha/`（Alpha）两处读取，打包时整个放进 recovery ramdisk。每个目录含：

| 文件 | 用途 | ramdisk 权限 |
| --- | --- | --- |
| `magiskboot` | 解/压 boot 镜像 | `0755` |
| `magiskinit` | 首阶段注入 | `0755` |
| `magisk` | 用户态主程序 | `0755` |
| `init-ld` | 动态链接器注入 | `0755` |
| `boot_patch.sh` | 一键打补丁脚本 | `0755` |
| `util_functions.sh` | 脚本共用函数 | `0755` |
| `stub.apk` | 隐藏应用的桩 | `0644` |

打包器（`skyward-pack`）把这些以 `system/bin/magisk/<name>` 与 `system/bin/magisk-alpha/<name>`
写入 ramdisk，可执行位由文件名决定（上表）。两个通道共用一套打包逻辑，只是目录不同。

---

## 3. 安装目标：init_boot

### 3.1 为什么是 init_boot

GKI 设备把 kernel 放 `boot`、ramdisk 放 `init_boot`。Magisk 的 `boot_patch.sh` 打的是**ramdisk
所在的镜像**，所以目标是 `/dev/block/by-name/init_boot{slot}`。槽来自系统当前槽（`skyward-vab`），
取不到时回退 `_a`。

### 3.2 一键安装做了什么

`install_one_click(channel, slot)`（`crates/skyward/src/magisk.rs`）：

1. 定位该通道的工具目录（`/system/bin/magisk` 或 `/system/bin/magisk-alpha`），确认
   `boot_patch.sh` 在。
2. 把 `init_boot{slot}` **整块拷贝**到工作目录（`/skyward/run/magisk-boot.img`）。
   分区是块设备，`fs::copy` 会拒，所以用 `File::open` + `io::copy`。
3. 在工具目录里跑 `./boot_patch.sh magisk-boot.img`：脚本按相对名调用同目录的 `magiskboot`，
   产出 `new-boot.img`。
4. 用 `skyward_install::image::flash` 把 `new-boot.img` 写回 `init_boot{slot}`。
5. 从脚本输出里挑一行（含 `Magisk`/`Patching`/`Done`）作为给界面的提示。

### 3.3 双通道

「一键安装」是一个**折出子菜单**：点一下，子菜单在下方展开，内含 **Stable**（`system/bin/magisk`）、
**Alpha**（`system/bin/magisk-alpha`）与「从存储选 zip」三项，每一项带**滑动确认**，滑到底才真正执行。
两者都写同一个 `init_boot{slot}`，先装哪个、后用哪个由用户选。

---

## 4. 界面上能做什么

「高级」页新增 **Magisk** 入口（与 SukiSU 同页，见 [sukisu.md](sukisu.md)）。页面分四段：

1. **状态**：未安装 / 已安装（版本）/ 读取失败（附原因）。状态行**直接展示，不再是可点的入口**。
2. **操作**：**一键安装**折出子菜单（Stable / Alpha / 从存储选 zip），每项带滑动确认；
   此外「已安装」时显示当前装的通道与版本。
3. **检查更新**：查 Magisk 官方 channel（`magisk-files` 的 `stable.json`），比版本号判断是否更新。
4. **模块**：`/data/adb/modules` 下 Magisk 管理的模块，每行一个开关，行尾一个 **⊗ 删除钮**。
   点 ⊗ **折出子菜单**（模块名 + 「下次启动移除」+ 滑动确认），**滑动确认才标记移除**，
   由 Magisk 下次启动真正删除；不会单击即删。

两处保守处理：

- **写 init_boot 是破坏性的**：页面只在实际安装时动作，不做任何静默改写。
- **读不出 init_boot / 没装 Magisk 时只给该给的入口**，不给会误导的操作。

此外，**与 SukiSU 互斥**（都作用于同一个 `init_boot`，见 [sukisu.md](sukisu.md#6-与-magisk-的关系并存二选一激活)）：
SukiSU 已生效时，一键安装的滑钮**灰显**（`sukisu_in`），从界面上就阻止在已打补丁的 `init_boot`
上再叠一层；即使绕过界面，`install_one_click` 也会做原厂校验并拒绝。

### 4.1 界面与运行时的分工

沿用上游的分层：界面只产出 `Effect`，由运行时（`crates/skyward/src/ui.rs`）执行。

| 动作 | Effect | 运行时做什么 |
| --- | --- | --- |
| 进入页面、刷新 | `ReadMagisk` | 读 `/data/adb/magisk` 的版本（`util_functions.sh` 的 `MAGISK_VER`/`MAGISK_VER_CODE`）与 `/data/adb/modules` |
| 一键安装（子菜单项） | `InstallMagisk(channel)` | §3.2 的 `install_one_click`，目标 = 当前槽的 `init_boot` |
| 检查更新 | `CheckMagisk` | 查 `skyward-net` 的 stable channel，比 version code |
| 开关模块 | `MagiskEnabled { id, enabled }` | 在 `/data/adb/modules/<id>` 下加或删 `disable` 文件 |
| 点 ⊗ 折出删除子菜单 | `MagiskRemove(i)`（界面内 toggle，不直发 Effect） | 无：`module_removing` 置为 `Some(i)`，页面重画 |
| 滑动确认删除 | `Confirm::RemoveMagiskModule(i)` | 发 `Effect::MagiskRemove(id)` → 在模块目录加 `remove` 标记，由 Magisk 下次启动真正移除 |

模块目录名做过校验：空、含 `/`、`\` 或 `..` 一律拒绝，防止路径逃逸。离开页面时
`module_removing` 复位（`nav.rs` 出栈时置 `None`），子菜单不会跨页残留。

---

## 5. 风险与回退

写 `init_boot` 是**破坏性操作**：写坏了设备无法开机（但可进 fastboot 刷回）。

- **先备份**：至少备份 `init_boot_a`（以及 `boot_a`、`vendor_boot_a`、`recovery_a`、`dtbo_a`、
  `vbmeta_a`），并核对 sha256。步骤见 [xuanyuan-port.md](xuanyuan-port.md)。
- **恢复原厂**：把备份的原厂 `init_boot` 直接刷回分区即可（Magisk 只改这一处）。
- **只在原厂 `init_boot` 上打补丁**：`install_one_click` 先校验当前 `init_boot` 必须是原厂
  （与 SukiSU 携带的原厂镜像逐字节比较；无原厂参照时看 `/data/adb/ksu` 标记），否则拒绝——
  防止在 SukiSU（或已打过的 Magisk）补丁上叠加第二层补丁，见
  [sukisu.md](sukisu.md#6-与-magisk-的关系并存二选一激活)。
- 设备已解锁，AVB 不校验自签镜像；但**回滚索引**仍会被 bootloader 检查，因此不要刷比当前更旧的镜像。

---

## 6. 尚未实现

- **在线更新 Magisk 本体**：页面能查 channel 是否有更新，但"从 channel 下载新 build 并重新打补丁
  `init_boot`"尚未做。目前的更新方式是重新构建/更新 `devices/xuanyuan/magisk/` 再走一键安装。

页面行为已在真机上验证过（见 [verification.md](verification.md#3-真机验证build-5)），
尚未核对的是 Magisk **在系统内**接管模块的完整表现（recovery 只写标记，真正生效在下次开机）。
