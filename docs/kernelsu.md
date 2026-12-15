# KernelSU 集成设计

本文说明本分支如何在 recovery 内提供 KernelSU 管理：模块从哪来、写到哪里、开机时怎么被加载、
界面上能做什么、出错怎么退回去。

结论先放前面：**KernelSU 以内核可加载模块（LKM）的形式集成，模块本体被写进手机 vendor_boot 分区的
vendor ramdisk，由 first stage init 按 `lib/modules/modules.load` 加载**；recovery 里新增一个
**KernelSU** 页面负责安装、卸载与模块开关。整个流程不需要重新编译内核。

---

## 1. 约束与前提

| 项 | 值 |
| --- | --- |
| 机型 | 小米 15 Ultra（`xuanyuan`），A/B 双槽 |
| 系统 | HyperOS `OS4.0.5.0.XOACNXM`（Android 17） |
| 内核 | `6.6.118-android15-8-gf72a02f47f4b-abogki551678766-4k`，4 KiB 页，`modversions` |
| KMI | `android15-6.6`（GKI，模块接口冻结） |
| recovery 分区 | 100 MiB（`104857600` 字节），本分支的镜像按整分区尺寸产出 |

因为内核镜像在 `boot` 分区、而 vendor ramdisk 在 `vendor_boot`，GKI 设备上"把代码塞进内核镜像"这条老路
要重打包 `boot` 并承担 KMI 校验风险；KernelSU v3 起官方推荐的做法是**构建可加载模块**（`kernelsu.ko`），
由用户态把模块交给内核。本分支采用这条路。

---

## 2. 模块从哪来

模块用 KernelSU 官方的 **ddk** 工具链、针对**真实内核**（`ddk-env/kdir/android15-6.6`，含 `vmlinux`、
`Module.symvers`、`.config`）以 Host 模式构建，产物是单个 `kernelsu.ko`。构建要点：

- `CONFIG_KSU=m`，交叉编译为 `ARCH=arm64 LLVM=1 LLVM_IAS=1`，clang 取该 KMI 对应的 `clang-r510928`。
- 构建末尾会跑 KernelSU 自带的 `check_symbol`，用 `vmlinux` 核对模块引用的符号都在。
- 生成的模块 **不导出 `__versions` 条目**（`__versions` 段存在但为空）。这一点对能否加载很关键，见 §4。

产物大小约 4.9 MB（含 BTF 与调试信息）。本仓库**不分发该二进制**：它派生自 KernelSU 源码，
请在本地按 KernelSU 的说明构建，再按 §5 打包。

---

## 3. 模块写到哪里：vendor_boot 与注入点

### 3.1 vendor_boot 的结构

`vendor_boot` 用 Android 的 vendor boot header（magic `VNDRBOOT`），v3 头 2112 字节、v4 头 2128 字节，
各段按页对齐顺序排布：

```
┌──────────────────────────────┐
│ header (v3 2112 / v4 2128)   │
├──────────────────────────────┤ ← 页对齐
│ vendor ramdisk               │   xuanyuan: 36 199 845 字节（LZ4 legacy 压缩的 newc）
├──────────────────────────────┤ ← 页对齐
│ DTB                          │   xuanyuan: 4 113 008 字节
├──────────────────────────────┤ ← 页对齐（仅 v4）
│ vendor ramdisk table         │
├──────────────────────────────┤ ← 页对齐（仅 v4）
│ bootconfig                   │
└──────────────────────────────┘
```

**注意**：vendor_boot 没有 kernel 段（内核在 `boot` 分区）。重打包时最容易踩的坑是"只重写
header + ramdisk + dtb"——那样会**丢掉 v4 的 ramdisk table 与 bootconfig**，导致设备起不来。
本分支的 `VendorBootImage` 把 v4 的两段原样保留，重排时按页对齐依次放回。

### 3.2 vendor ramdisk 里怎么组织

vendor ramdisk 解包后（xuanyuan 共 439 个条目）顶层只有两个目录：

```
first_stage_ramdisk/
lib/modules/           ← 439 个条目里绝大多数是 .ko
    modules.load       ← 开机加载清单：每行一个模块文件名
    modules.dep        ← 依赖图：<模块>: <依赖>…
```

first stage init 会按 `modules.load` 逐行加载模块。**这就是注入点**：把模块放进 `lib/modules/`，
并在 `modules.load` 里登记一行即可，不需要改任何 init 脚本、也不需要额外的 sepolicy 规则。

### 3.3 安装时具体改四处

| 位置 | 改法 |
| --- | --- |
| `lib/modules/kernelsu.ko` | 新增，模式 `0644` |
| `lib/modules/modules.load` | 末尾追加一行 `kernelsu.ko`（已在则不重复追加） |
| `lib/modules/modules.dep` | 末尾追加一行 `lib/modules/kernelsu.ko:`（无依赖） |
| header `vendor_ramdisk_size` | 按新 ramdisk 长度重算 |

卸载时把这四处**逐一还原**（删文件、删那两行、重算长度），DTB 与 v4 各段不动。

### 3.4 压缩格式

内核的 initramfs 解包器只认 **LZ4 legacy framing**（magic `0x184C2102`，之后每 8 MiB 一个块，
块前是长度），不认标准 LZ4 帧。因此重打包用**纯 Rust 的 `lz4_legacy`** 实现，而不是调用外部 `lz4`
命令——recovery 运行在手机上，那里没有 `lz4`。

代价是压缩率略低于 `lz4 -12`：安装后 vendor ramdisk 由约 49.2 MB 变为 **54 253 121 字节**，
仍远小于 100 MiB 的分区。

---

## 4. 开机时怎么加载，以及为什么 KMI 对得上

内核加载一个模块要过三道关，本分支的模块在真机上过了前两道：

1. **vermagic**：`same_magic()` 在模块带 CRC 时**忽略空格前的内核版本部分**，只比较其后的配置串
   （`SMP preempt mod_unload modversions aarch64`）。本模块的 `__versions` 段存在（尽管为空），
   因此内核版本差异（构建用 KMI 6.6.127 / 设备 6.6.118）不构成拒绝理由。
2. **符号版本**：`check_version()` 在模块的 `__versions` 里找不到某个符号时会走
   "Broken toolchain. Warn once, then let it go" 分支**放行**（`pr_warn_once` + `return 1`）。
   本模块的 `__versions` 为空，于是所有符号都走这条放行路径。
3. **符号存在性**：由 KernelSU 的 `check_symbol` 在构建期对照 `vmlinux` 核对。

另外，KernelSU 自己的加载器（`ksuinit`）在首次加载被拒时会从 kmsg 里读出内核要求的 vermagic、
改写 `.modinfo` 后重试一次——这是官方 LKM 能跨 KMI 小版本使用的原因。本模块不需要这一步。

**实测结论**：在设备上对已加载同模块的系统执行 `insmod kernelsu.ko`，返回 `File exists`（`-EEXIST`）。
同名模块冲突发生在解析、vermagic 与符号检查**之后**，因此这条返回说明三道关都过了（详见
[verification.md](verification.md)）。

---

## 5. 界面与运行时

### 5.1 页面

recovery 首页「系统」组的第一行是 **KernelSU**。页面分三段：

1. **状态**：未安装 / 已安装（附模块大小）/ 读取失败（附原因）/ 正在写入。
2. **操作**：安装或卸载（按状态二选一）、刷新。
3. **模块**：`/data/adb/modules` 下 KernelSU 管理的模块，每行带一个开关。

两处保守处理：

- **写入进行中不显示任何操作项**，避免重复写分区。
- **读不出 vendor_boot 时只保留"刷新"**：读不了的镜像也改不了，此时给"安装"是误导。

### 5.2 界面与运行时的分工

沿用上游的分层：界面只产出 `Effect`，由运行时（`crates/skyward/src/ui.rs`）执行。

| 动作 | Effect | 运行时做什么 |
| --- | --- | --- |
| 进入页面、刷新 | `ReadKernelSu` | 读 vendor_boot，报告模块是否存在；读 `/data/adb/modules` |
| 安装 | `InstallKernelSu` | 读 vendor_boot → 注入 recovery 自带的 `kernelsu.ko` → 写回分区 |
| 卸载 | `RemoveKernelSu` | 读 vendor_boot → 摘除模块与清单 → 写回分区 |
| 开关某模块 | `SetKernelSuModule { id, on }` | 在 `/data/adb/modules/<id>` 下加或删 `disable` 标记 |
| 删除某模块 | `RemoveKernelSuModule { id }` | 加 `remove` 标记，由系统开机时真正移除 |

状态类型是 `KernelSu { module: Option<usize>, modules: Vec<Module> }`；界面在拿到运行时回传的结果后
统一走 `App::set_kernelsu`。

### 5.3 recovery 自带的模块放在哪

`skyward/kernelsu.ko`。路径常量在 `skyward_config::ramdisk::KERNELSU`，**打包器与运行时共用同一个常量**，
避免两边各写一份路径而漂移。打包时由 `skyward-pack recovery --kernelsu <path>` 写入；不带这个参数
就出一个不含模块的镜像（上游 CI 正是这样构建的）。

---

## 6. 风险与回退

写 vendor_boot 是**破坏性操作**：写坏了设备无法开机（但可进 fastboot 刷回）。

- **先备份**：至少备份 `vendor_boot_a`（以及 `boot_a`、`init_boot_a`、`recovery_a`、`dtbo_a`、
  `vbmeta_a`），并核对 sha256。步骤见 [xuanyuan-port.md](xuanyuan-port.md)。
- **恢复原厂**有两条路：一是在页面里"卸载"（只摘模块，其他段不动）；二是把备份的原厂
  `vendor_boot` 直接刷回分区。
- 设备已解锁，AVB 不校验自签镜像；但**回滚索引**（rollback index）仍会被 bootloader 检查，
  因此不要刷比当前更旧的镜像。

---

## 7. 尚未实现

- **在线更新模块**：从 KernelSU 发布取新版本并写回 vendor_boot，尚未实现。目前的更新方式是重新构建
  `kernelsu.ko` 再走一遍安装。
- **真机界面实测**：镜像已产出，但尚未刷入验证页面行为，见
  [verification.md](verification.md#尚未验证的部分)。
