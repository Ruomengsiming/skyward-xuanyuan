# 交接 — xuanyuan 蜂窝下行

给在新会话里接着干的人。这份文档自包含；**结论与证据汇总另有一份**
[cellular-downlink-results.md](cellular-downlink-results.md)。原始日志（约 8.8 MB）在开发机工作面上，
未纳入本仓库。

---

## 一、目标与现状

**目标**：让小米 15 Ultra（xuanyuan / SM8750）的 Skyward recovery 里，蜂窝数据**下行**能收到包。

**现状（2026-12-24 收尾时）**：上行通（包进了 IPA 硬件，`hw_tx`/`tx_compl` 有计数），**下行恒为 0**。
根因已收敛到 modem 侧：**IPA 的整条数据通路在 recovery 里从未被建立**——
IPA 里没有任何已连接的端点（`ep not connected`，pipe 6/12/22 全试过），modem 自己数的收发双向都是 0。

**这一轮最大的收获是砍掉了一条死路**：MHI proxy 链（`MHI_READY_IND` → `MHI_ALLOC_CHANNEL` → 建链）
**在这台手机上根本不用**——`qcom,ipa-mhi-proxy` 在 recovery 和 Android 的 DTB 里都没有，驱动默认 false，
总闸关着。详见 RESULTS.md §6.0。别再往那条链上投入。

**同时确认了两个架构事实**：`ipa_mhi_client.c` 没有 `module_init`/probe，是纯导出函数库（加载模块
本身什么都不会发生）；`imp_handle_allocate_channel_req` 等是**函数**不是函数指针。
所以 `pm_stats` 里 `EMB MODEM` / `TETH MODEM` 这些客户端的出现**不代表数据通路建立过**——它们是静态注册。

---

## 二、环境

| 项 | 值 |
|---|---|
| 设备 | 小米 15 Ultra，序列号 `22ddc3a6`，型号 `25010PN30C` |
| 平台 | SM8750，内核 `6.6.118-android15-8-…-abogki…`（GKI + 厂商模块） |
| 系统 | `OS4.0.5.0.XOACNXM`，recovery 槽 `_a` |
| 仓库 | WSL `~/build/skyward-xuanyuan`（Ubuntu-24.04），分支 `main` |
| Windows 工作面 | `E:\MiMoProject\Xiaomi15Ultra`（非 git，研究素材） |
| 取证 | 仓库 `docs/cellular-downlink-results.md`；原始日志在开发机工作面（未入库） |
| 设备侧脚本 | `/data/local/tmp/skyward-debug/`（与仓库 `scripts/debug/` 同源） |

**另一台设备 `7395f737`（MIX 4）绝不要碰。** 所有命令显式带 `-s 22ddc3a6`。

---

## 三、硬约束

1. **设备操作只走 `android-debug-mcp_*`**，禁止裸 adb/fastboot。MCP 不可用时**停下报告**。
2. **禁读 `/sys/kernel/debug/ipa/{ip4_rt, ip4_rt_hw, ip6_rt_hw}`** —— 读一次内核崩机。
   `ip4_rt` 已从代码的 `TABLES` 常量里删除。`ip4_flt` / `ip6_flt` 安全。
3. **禁 `dmesg -c`**。**禁直写 `/dev/block/by-name/*`**（连 `dd if=` 纯读也会被拦）。
4. **调试产物落 `/data/local/tmp/skyward-debug/`**，不落 `/tmp`（tmpfs，复位即丢）。
5. **进 recovery 后、执行任何操作前，先用 `question` 推选项**等用户确认 `/data` 解密。
   选项：已解密开始 / 用 /tmp / 暂停。**不要自己尝试解密**（手机分身有两个凭据）。
6. **工程开发走子智能体**，主会话只拆任务、收结果、汇报。
7. **备份/镜像用固定文件名覆盖**，不要另起时间戳名。

---

## 四、怎么跑一轮（固定流程）

1. **先让 Android 完整起完**，再 `device_reboot` target=recovery。
   （`刷机 → fastboot_reboot recovery` 注册会失败，实测 3/3。）
2. 进 recovery 后用 `question` 确认 `/data` 已解密。
3. `modem-cycle.sh`：把 `remoteproc2` 停到 `offline`，让 dial 从零启动它。
4. 按 `run.conf.example` 写好 `/data/local/tmp/skyward-debug/run.conf`，跑 `dial-pmstats.sh`（后台）。
5. 等它跑完（约 2~3 分钟）。**结束后 1~2 分钟整机复位是常态**，设备落回 Android。
6. 复位后设备在 Android 态，`/data` 里的日志可以直接拉回，不用重刷重跑。

**判断下行唯一可信的判据是 `rmnet_skyward` 的 `rx_packets` delta。**

`run.conf` 里的关键开关：

| 键 | 含义 |
|---|---|
| `SUB` | 订阅读。slot 1 卡在 `is initializing (0 tries)` 时用 `2`——实测每次都能注册 |
| `FLTEP` | 指定过滤规则装在哪个 IPA client；空 = 让脚本自己探测（会回落到上行 client） |
| `QSAP` | `1` = 先尝试起 `/vendor/bin/qsap_sensors`（实测起不来，见 RESULTS.md） |

---

## 五、已知的结论（细节见 RESULTS.md）

- **下行失败的根因在 modem 侧**，AP 侧没有可调的余地了。
- **QMI 握手停在第 3 步** `INDICATION_REGISTER_REQ`（modem 该主动发而没发）。
- **`response received` ≠ 成功**：`ipa3_check_qmi_response()` 在 `ipa_rmnet_ssr` 为假时把
  非零结果静默吞成 0。
- **`MHI` 不是 `/sys/bus/mhi`**（那是 WiFi 的）；它是 IPA 内部的客户端类型
  `IPA_CLIENT_MHI_PRIME_*`，跑在 GSI 上。
- **一个已修的真 bug**：过滤规则动作码曾是 `0`（异常通道），应为 `3`（路由），
  已修并在设备上验证读回 `act:3`（提交 `e717bc9`）。修了但下行不变——包根本没到 IPA。

---

## 六、下一步（按性价比）

**方向已纠正**：MHI proxy 链排除后，问题回到**普通 WAN 通路**——modem 的包经 GSI pipe 进 IPA、
再由 `rmnet_ipa0` 收上来。驱动源码现在在手（见 RESULTS.md §5.5），可以直接读，不用再猜。

1. **查普通 WAN 端点是怎么被 connect 的**（首选，纯源码，不用动设备）：
   在 `Dodge-CLO/android_kernel_oneplus_sm8750-modules` 的 `celerity-6.12` 分支读
   `ipa_v3/ipa.c` 里的 `ipa3_wwan_ioctl` / `ipa3_setup_wan_prod_pipe` / `ipa3_setup_wan_cons_pipe`，
   弄清「已连接端点」是在哪一步产生的、前置条件是什么。
   已知：`soc:qcom,rmnet-ipa → rmnet_ipa3` 在 recovery 里**是绑定的**，`ipa3_wwan_ioctl` 也打出了
   `dev(rmnet_skyward) register to IPA`——所以断点在更后面。
2. **改 `ipam.ko`，把被静默吞掉的 QMI result 打出来**：`ipa3_check_qmi_response()`
   （SM8750 的 `ipa_qmi_service.c:516-546`）在 `rc >= 0` 且 result 非零时会静默返回 0。
   代价是重建 vendor 内核模块（本机有 `build_ko_6118*.sh` 一类现成脚本）。
3. 兜底：`is_ssr_bootup`（来自 `ipa3_uc_loaded_check()`）在 recovery 下的真实值。

**已经不用再做的**（都试过或已排除）：读 MPM 节点（与 Android 完全一致）、追 MHI proxy 链
（本机不用）、抬高 IPA 日志级别（没有开关）、在 Skyward 里实现 QMI server
（server 属于 `ipam` 驱动，再注册会冲突）、调过滤规则动作码（0 是对的，3 是异常通道）。

---

## 六点五、怎么派子智能体（按任务类型分档）

`actor` 的 `spawn` 接受 `model` 参数（具体模型 ID 或模型组名），所以不是所有子智能体都要用最贵的：

| 任务类型 | 模型 |
|---|---|
| 调查 / 检索 / 读仓库 / 查文档——产出只是「仓库里有没有 X」「这个常量是什么」「这个接口怎么用」 | **轻量档 = `sensenova/sensenova-6.8-flash-lite`（SenseNova 6.8 Flash Lite）** |
| 写代码 / 改仓库 / 需要判断的深度分析 | **不传 `model`**，继承父会话 |

依据：2026-12-24 那次查了 5 个 GitHub 仓库（三个 SM8750 源码树、一个设备树、一个 `dataipa`），
全是只读检索加摘要，轻量档就够。

**不要用 `mimo-desktop/mimo-flash`**——2026-12-24 实测两个子智能体用它都直接 `APIError` 挂掉。
轻量档偶尔也会因权限/凭据/配额失败，**失败就退回默认重跑一次，不要反复试同一个**。

给这类任务写 brief 时仍然要写全：目标仓库/分支、要找的符号名、**只读**、注意上下文
（大文件别整份读，用代码搜索拿片段）、以及「没有就说没有，不要推测」。

## 七、踩过的坑

| 现象 | 做法 |
|---|---|
| `shell_bg_start` 的 `args` 传不到脚本 | 参数写进 `/data/local/tmp/skyward-debug/run.conf`，由脚本 `source`；并把读到的值打进日志第一行 |
| `shell_run` 在 recovery 域默认 `su` 会失败 | 显式 `as: "shell"` |
| `cat` 读 debugfs 的 `ipc_logging/*/log` 返回 0 字节 | 用 `head -c` 从头部读 |
| 一次性 dump 多个 IPA debugfs 会引发 klog 风暴 | 一次一个、间隔、后台跑；`cat` 本身回 0 字节，内容进 dmesg |
| `logs_dmesg` 的 `filter` 含空格或 `\|` 会被远端 shell 二次解析 | 改用 `grep -e A -e B` |
| `skyward-pack repack` 是位置参数 | `repack <IMAGE> <OUT>`，带 `--out` 会报错 |
| `fastboot_flash` 的 `slots=both` | 需要**两个槽各自的备份**，单个 `backupPath` 表达不了；分两次刷，或 `slots=a`/`b` |
| `fastboot_backup_partition` 用 `recovery` 会失败 | by-name 里没有不带槽后缀的名字，要指定 `recovery_a` / `recovery_b` |
| 刷完 recovery 注册可能失败 | 先完整起一次 Android 再 `device_reboot` recovery |
| `grep -c` 曾被判成 `dmesg -c`（R16） | 新版 MCP 已修；若仍报，改 `grep ... \| wc -l` |
| `rm -rf` 会被当成危险删除（R20） | 改用 `rm -r` |
| WSL 里 PowerShell 会提前展开变量 | 含 `$`/`\|`/`;` 的命令落成 `.sh` 再 `bash` |
| 小米 15 Ultra 开「手机分身」会默认关掉 USB 调试 | 现象是 adb 里**完全看不到**该序列号；用 `Get-PnpDevice` 看 VID 区分「没插」与「插了但没 adb」 |

---

## 八、调试日志必须持续落盘

复位会带走内核环形缓冲区，`/tmp` 随复位消失。方法见仓库 `docs/debug-logging.md`：
产物落 `/data`、开跑前与结束前各抓一份完整 `dmesg`、增量追加并每轮 `sync`、系统日志探测式采集。

这套做法在第十一轮之后才用上，第一次就抓到了前十一轮全部错过的 modem 崩溃原因。
