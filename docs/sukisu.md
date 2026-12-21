# SukiSU 集成设计

本文说明本分支如何在 recovery 内提供 SukiSU 管理：预烘焙的镜像从哪来、安装时写到哪里、
为什么只在设备内核匹配时才刷、怎么卸载、以及它与 Magisk 的关系。

结论先放前面：**SukiSU 以「预烘焙」的形式集成 —— 打包时把用 SukiSU-Nova v3.0.0 打补丁后的
`init_boot` 镜像连同原厂 `init_boot` 一起放进 recovery ramdisk（`system/bin/sukisu/`）**；
「高级」页新增一个 **SukiSU** 页面，安装时把预烘焙镜像写回当前槽的 `init_boot`，卸载时写回
原厂镜像。整条流程不需要在手机上运行补丁脚本。

关键安全点：**预烘焙镜像对内核是精确匹配的**。设备的 `uname -r` 必须与镜像构建时完全一致，
否则**拒绝刷入**（fail-closed），因为镜像里的 `init_boot` 属于另一个内核，刷错可能无法开机。

---

## 1. 约束与前提

| 项 | 值 |
| --- | --- |
| 机型 | 小米 15 Ultra（`xuanyuan`），A/B 双槽 |
| 系统 | HyperOS `OS4.0.5.0.XOACNXM`（Android 17） |
| 内核 | `6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k`，4 KiB 页 |
| 布局 | GKI：内核与 ramdisk 分居 `boot` 与 `init_boot`，vendor ramdisk 在 `vendor_boot` |
| SukiSU | 官方 **SukiSU-Nova v3.0.0**，GPL-2.0 |
| recovery 分区 | 100 MiB（`104857600` 字节），本分支的镜像按整分区尺寸产出 |

因为 ramdisk 在 `init_boot`，SukiSU 预烘焙的也是 `init_boot_a`（或 `_b`），与 Magisk 相同。

---

## 2. 预烘焙的镜像从哪来

### 2.1 为什么是预烘焙

GKI 设备上 SukiSU 有两种装法：一是像 Magisk 那样在手机上对 `init_boot` 现打补丁；二是**把
补丁后的镜像预先构建好**，随 recovery 一起分发。本分支采用第二种（方案 A 预烘焙）：

- 不需要在手机上跑 `boot_patch.sh` 之类的脚本，安装只做「把镜像写回分区」一步。
- 代价是**镜像绑定到具体设备与内核**：它由本机原厂 `init_boot` 补丁而来，换机型、换系统版本、
  换内核都可能不适用。因此见 §4 的精确匹配判别。

### 2.2 镜像文件

本分支从 `devices/xuanyuan/sukisu/` 读取两个镜像，打包时整目录放进 recovery ramdisk：

| 文件 | 内容 | 用途 | ramdisk 路径 | 权限 |
| --- | --- | --- | --- | --- |
| `sukisu_patched_boot.img` | 用 SukiSU-Nova v3.0.0 打补丁后的 `init_boot`（8388608 字节） | 安装 | `system/bin/sukisu/sukisu_patched_boot.img` | `0644` |
| `stock_init_boot.img` | 该镜像的原厂 `init_boot`（8388608 字节） | 卸载 | `system/bin/sukisu/stock_init_boot.img` | `0644` |

镜像派生自 SukiSU-Nova v3.0.0（GPL-2.0）与本机原厂 `init_boot`。**本仓库随源码一起提交**
`devices/xuanyuan/`（含 Magisk 工具与 SukiSU 镜像），打包时直接按 §3 使用；要换新版本时，按
SukiSU 官方说明重新构建后替换该目录下的镜像即可。目录里的 `version` 文件记录构建所用的
SukiSU-Nova 版本（如 `v3.0.0`），供页面「检查更新」比对。

---

## 3. 打包与安装目标

### 3.1 打包

`skyward-pack recovery --sukisu-dir devices/xuanyuan/sukisu …` 会把该目录下所有普通文件以 `0644`
写入 `system/bin/sukisu/`（见 [build.md](build.md)）。不带这个参数就出一个不含 SukiSU 的镜像。

### 3.2 安装 / 卸载写哪里

SukiSU 预烘焙的是 `init_boot`，所以写回 `/dev/block/by-name/init_boot{slot}`，槽来自系统当前槽
（`skyward-vab`），取不到时回退 `_a`。

- **安装**（`sukisu::install`，`crates/skyward/src/sukisu.rs`）：确认 `sukisu_patched_boot.img` 在 →
  读设备内核 → **内核必须精确等于 `EXPECTED_KERNEL`**，否则返回错误（见 §4）→ 把预烘焙镜像写回
  `init_boot{slot}`。
- **卸载**（`sukisu::uninstall`）：确认 `stock_init_boot.img` 在 → 写回 `init_boot{slot}`。写回原厂
  镜像即把 SukiSU 取出，**不需要再重启**。

---

## 4. 内核判别：精确匹配，fail-closed

预烘焙镜像由本机原厂 `init_boot` 而来，属于**某个具体内核**。刷错内核的 `init_boot` 是设备无法
开机的直接原因，所以判别做成**精确匹配且失败关闭**：

- 常量 `EXPECTED_KERNEL = "6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k"`
  （`crates/skyward/src/sukisu.rs`）。
- 安装时读设备 `uname -r`（`skyward_info::kernel_release()`），**字符串完全相等**才算匹配。
- 不匹配时**拒绝刷入**，错误为
  `kernel mismatch: this SukiSU image is built for <EXPECTED_KERNEL>, but the phone runs <kernel>; refusing to flash it`。
- 界面在「高级 → SukiSU」页展示「镜像适配内核 / 本机当前内核 / 内核校验」，并在不匹配时追加
  拒绝说明（见 §5）。

---

## 5. 界面上能做什么

「高级」页新增 **SukiSU** 入口。页面分四段：

1. **状态**：恢复包是否携带两个镜像；未携带时说明「这个版本不携带 SukiSU 镜像，因此无法安装
   或移除」，不给任何操作入口。状态行**直接展示，不再是可点的入口**。
2. **内核**：镜像适配内核 / 本机当前内核 / 校验结果（匹配或不匹配）。
3. **操作**：**安装 SukiSU** 与 **移除 SukiSU** 两个入口。
4. **检查更新**：`devices/xuanyuan/sukisu/version` 里的 SukiSU-Nova 版本，与 GitHub
   `SukiSU-Nova` 的 `releases/latest` 比对。联网后自动查一次，之后可用**检查更新**按钮重查；
   查到更新则显示新版本号与发布地址，否则显示「已是最新」。**查询到的新版本不能在线下载**——
   预烘焙镜像是设备原厂 `init_boot` 本地打补丁生成的，必须先重新构建再替换，故页面只提示版本，
   不提供下载或自动更新。未联网时按钮下方提示「请先连接 Wi-Fi」。

保守处理：

- **未携带镜像时不显示任何操作**，只给「无法安装或移除」的说明。
- **内核不匹配时两个入口仍在**，但操作下方追加拒绝说明（`refuse_note`）；且即使点了安装，
  运行时也会再次做精确匹配并拒绝（双保险：界面提示 + 运行时 fail-closed 校验）。

5. **模块**：与 Magisk 页**共用同一套模块列表**（`/data/adb/modules`，见
   [magisk.md](magisk.md#4-界面上能做什么) 第 4 段）：每行一个开关，行尾 **⊗ 钮折出删除子菜单**，
   滑动确认才标记移除。SukiSU 与 Magisk 作用于同一模块目录，因此两页显示的内容一致。

### 5.1 界面与运行时的分工

沿用上游分层：界面只产出 `Effect`，由运行时（`crates/skyward/src/ui.rs`）执行。

| 动作 | Effect | 运行时做什么 |
| --- | --- | --- |
| 进入页面、刷新 | `ReadSukiSU` | 读 `system/bin/sukisu` 下两个镜像是否存在 + 设备内核，回报 `SukiSUInfo` |
| 进入页面（联网，未查过）或「检查更新」 | `CheckSukiSU` | 读 `version` 文件里的构建版本，查 GitHub `SukiSU-Nova` 的 `releases/latest`，回报 `SukiSUNewest { version, url, newer }` |
| 安装 | `InstallSukiSU` | §3.2 的 `sukisu::install(slot)`，先做内核精确匹配，不匹配拒绝 |
| 卸载 | `UninstallSukiSU` | §3.2 的 `sukisu::uninstall(slot)`，写回原厂镜像 |

状态类型是 `SukiSUInfo { patched, stock, expected_kernel, kernel }`；`kernel_matches()` 精确比较，
`usable()` 要求两个镜像都在。检查更新的状态是
`SukiSUCheck { Idle, Asking, Failed, Answered(SukiSUNewest) }`。

---

## 6. 与 Magisk 的关系：并存，二选一激活

recovery 同时携带 Magisk（Stable + Alpha）与 SukiSU 两套工具链，但**它们都作用于同一个
`init_boot` 分区**，所以**同一时刻只能有一个生效**。

- **安装 SukiSU** 写入的是预烘焙镜像——它由**原厂** `init_boot` 补丁而来，是**干净替换**：
  装 SukiSU 会把之前 Magisk 的补丁整个换掉，不会叠加。
- **安装 Magisk** 会读**当前** `init_boot` 再打补丁：若 SukiSU 已生效，当前 `init_boot` 已是
  SukiSU 补丁，Magisk 会在其上**叠加**再打一次补丁，结果不确定。

**警告**：不要在两者之间反复切换，也不要对「已打过补丁的 `init_boot`」再打一次补丁 —— 那是在
已改过的镜像上再改，结果不确定。**Magisk 的安装已内置这道校验**：`install_one_click` 先确认
当前 `init_boot` 是原厂，否则拒绝（见 [magisk.md](magisk.md#5-风险与回退)），所以「SukiSU → Magisk」
必须先写回原厂（SukiSU 页「移除 SukiSU」，或刷回备份）。要换成 SukiSU 时直接装 SukiSU 即可
（干净替换）。

两道互斥防线同时生效：

- **界面上**：SukiSU 已生效时，Magisk 页的一键安装滑钮**灰显**（`sukisu_in`），不给入口。
- **运行时**：即使绕过界面，`install_one_click` 的原厂校验也会拒绝在已打补丁的 `init_boot` 上再打补丁。

**注意 Magisk 只有「卸载模块」入口（模块行尾 ⊗ 钮，折出子菜单滑动确认），没有「卸载 Magisk 本体」
入口**——要还原原厂 `init_boot`，需靠 SukiSU 页「移除 SukiSU」或刷回备份。

---

## 7. 风险与回退

写 `init_boot` 是**破坏性操作**：写坏了设备无法开机（但可进 fastboot 刷回）。

- **先备份**：至少备份 `init_boot_a`（以及 `boot_a`、`vendor_boot_a`、`recovery_a`、`dtbo_a`、
  `vbmeta_a`），并核对 sha256。步骤见 [xuanyuan-port.md](xuanyuan-port.md)。
- **恢复原厂**：在页面里「移除 SukiSU」即写回 recovery 携带的原厂 `stock_init_boot.img`；或把
  备份的原厂 `init_boot` 直接刷回分区。
- **预烘焙是设备级定制**：镜像只对 `EXPECTED_KERNEL` 精确匹配的那台/那版机器适用。换机型、
  换系统版本、OTA 升级改变内核后，必须重新构建镜像；判别会在安装时拒绝不匹配的刷入。
- 设备已解锁，AVB 不校验自签镜像；但**回滚索引**仍会被 bootloader 检查，因此不要刷比当前更旧的镜像。

---

## 8. 尚未实现

- **在线更新 SukiSU**：页面能查出 `SukiSU-Nova` 的新版本，但预烘焙镜像必须用原厂 `init_boot`
  重新构建，不能在线下载，因此「检查更新」只提示版本、不自动更新（见 §5 第 4 段）。
- **系统侧 round-trip**：预烘焙镜像写回 `init_boot` 后设备是否如预期启动、卸载写回原厂镜像后是否
  完全还原，尚未用真机做「安装 → 重启 → 确认生效 → 移除 → 确认还原」。真机已核对的是 recovery
  页面行为与模块/互斥状态（[verification.md](verification.md#5-真机验证build-5)），不是 `init_boot`
  被改写后的系统侧表现（见 [verification.md](verification.md#尚未验证的部分)）。

---

## 9. 手工 LKM 支线：为什么 stock 内核上不可行

这一节不描述功能，只留结论：在 stock 内核上加一个**手工构建**的 `kernelsu.ko` 走不通，
要让 SukiSU 以 LKM 方式运行，只能重编带 `CONFIG_KSU=y` 的内核。本分支用的预烘焙镜像来自
官方 App 的 stock 兼容版（见 §2.2），与这里的手工构建无关。

### 9.1 失败点在符号解析，不在构建

`kernelsu.ko` 需要的 SELinux / LSM / audit 内部符号，stock 内核里**存在但没有导出**——
约 35 个，含 `policydb_read`、`avc_has_perm`、`cap_capable`、`change_pid`、`audit_log_*`、
`sidtab_*`、`avtab_*`、`ebitmap_*`、`mls_*`、`cond_compute_av`、`security_*`、`uts_sem`。
在 `security/selinux/`、`security/`、`kernel/` 里 `grep EXPORT_SYMBOL` 全部没有，而内核补丁
（`CONFIG_KSU=y`）加的正是这些导出。于是 `insmod` 在**符号解析阶段**就被干净拒绝，每个符号
一条：

```
kernelsu: Unknown symbol policydb_read (err -2)
```

模块**到不了** `mod_sysfs_setup`，所以「崩溃在 sysfs 注册阶段」这类解释不成立。

构建管线已被对照实验排除：同工具链、同 `module.h` 布局的最小空模块能加载
（`triv 12288 0 - Live`），recovery 里数百个厂商模块也全部 `Live`；设备 BTF 里
`struct module` 的 `btf_data@1328`、`source_list@1432`、`target_list@1448` 与我们编出的模块
一致。**失败点是符号，不是布局。**

### 9.2 `kptr_restrict=2` 会把符号地址读成 0

设备默认 `kptr_restrict=2`。recovery 里 adbd 是 uid 0、`u:r:su:s0`，但 su 域没有
`CAP_SYSLOG`，`/proc/kallsyms` 全被读成 0（`0000000000000000 T _text`）。把未定义符号绑到
地址 0 的模块，`module_init` 一跳就死。recovery 的 root 有完整 caps
（`CapEff=000001ffffffffff`），恢复只需一句：

```sh
echo 0 > /proc/sys/kernel/kptr_restrict
```

之后 `_text` 才是真实地址。KASLR 开着，所以**任何依赖 kallsyms 的步骤都必须每次开机现场
重做**；拿上一次 boot 的地址去补，结果是 `Exec format error`（ADR 溢出）。

### 9.3 绕 CRC 是清空 `__versions`，不是删段

`module_layout` 的 CRC 对不上时（设备与 kdir 各一个值），正确做法是**保留 `__versions` 段、
把段内容整段清零**：`check_version` 在段里找不到同名符号时走「no symbol version → 警告 +
放行」。**不要 `--remove-section`**——那会毁掉 ELF 结构，加载时报 `ENOEXEC` 且没有任何日志，
看起来像另一个问题。

CRC 差异本身来自 BTF/pahole 一类的构建配置差异，不是结构体布局差异；把它当作「ABI 不一致」
的证据是误判。

### 9.4 `ksud boot-patch`

官方 `ksud` 可以自己补 `init_boot`，不必开 App：

```sh
ksud boot-patch -b stock_init_boot.img -m android15-6.6_kernelsu.ko \
    --kmi android15-6.6 -o <输出目录> --out-name sukisu_patched_boot.img
```

`-o` 是**输出目录**（不是文件名），必须配 `--out-name`。产出 8388608 字节，v4 头，
ramdisk 3146965 字节，内嵌模块的 vermagic 与官方预编译一致。

### 9.5 结论

- stock 内核 + 手工构建的 `kernelsu.ko` **不可行**：符号解析就被拒，与 CRC、结构体布局、
  KASLR 都无关。
- 要 LKM，只能**重编带 `CONFIG_KSU=y` 的内核**，或改用不依赖这些未导出符号的 stock 兼容
  构建。
- 本分支取后者：官方 App 的 stock 兼容 `kernelsu.ko`（487424 字节）能加载，预烘焙镜像由它
  产出；手工 526152 字节版在符号解析被拒，已弃用。
