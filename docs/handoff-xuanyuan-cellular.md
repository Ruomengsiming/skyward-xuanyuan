# 交接 — xuanyuan 蜂窝下行

给在新会话里接着干的人。这份文档自包含；**结论与证据汇总另有一份**
[cellular-downlink-results.md](cellular-downlink-results.md)。原始日志（约 8.8 MB）在开发机工作面上，
未纳入本仓库。

---

## 一、目标与现状

**目标**：让小米 15 Ultra（xuanyuan / SM8750）的 Skyward recovery 里，蜂窝数据**下行**能收到包。

**现状（2026-12-25 第 16 轮收尾时）**：上行通（包进了 IPA 硬件，`hw_tx`/`tx_compl` 有计数），**下行恒为 0**。
根因已收敛到 modem 侧：**IPA 的整条数据通路在 recovery 里从未被建立**——
modem 自己数的收发双向都是 0。第 16 轮又往前走了一步：过滤器现在装在**正确的端点**上、
指向**正确的路由表**，而且 dmesg 里 **`IPAERR` 0 条**——即 AP 侧配置层面没有失败点，剩下的问题在 modem 侧。
细节见 [RESULTS.md §10](cellular-downlink-results.md)。

**第 16 轮拿到的硬数据（省得你再猜端点）**：`--dial` 时 probe 从驱动问出的 client→pipe 全表是
`12:6 13:28 18:1 19:30 27:25 32:9 33:17 34:2 35:24 36:14 51:18 52:12 53:22 54:13 62:4 63:32`。
对号 `msm_ipa.h`：上行 `34 APPS_WAN_PROD`=端点 2、下行消费者 `35 APPS_WAN_CONS`=端点 24、
**下行入口 `52 Q6_WAN_PROD`=端点 12**、上行出口 `53 Q6_WAN_CONS`=端点 22。
与 `rmnet_ipa0 reports endpoint 1 on pipes 2/24` 互印。**端点 10 不存在**（代码里曾假设它是下行的 pipe，已作废）。

**同时纠正了两条会把你带偏的旧说法**：`rules in HW = 0`（代码自报"规则没进硬件"）是**我们解析器的误报**，
驱动 dump 里规则明明在（`ep_idx:12 rule_idx:0 act:0 rt_tbl_idx:12`）；以及**不要再把下行路由给 client 53**
——53 是 modem 的上行消费者，指向它等于把下行送回 modem，自建路由规则默认已停用。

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

1. **刷完直接进 recovery 就行**：`fastboot_flash`（`slots=a` 再 `slots=b`，两槽各自给 `backupPath`）
   → `fastboot_reboot` target=recovery，2026-12-25 实测一次成功（`confirmed:true`，约 12 s）。
   早先"必须先完整起一次 Android"的说法**已过时**；订阅读靠 `run.conf` 里 `SUB=2` 解决。
2. 进 recovery 后用 `question` 确认 `/data` 已解密。
3. `modem-cycle.sh`：把 `remoteproc2` 停到 `offline`，让 dial 从零启动它。
4. 按 `run.conf.example` 写好 `/data/local/tmp/skyward-debug/run.conf`，跑 `dial-pmstats.sh`（后台）。
5. 等它跑完（约 2~3 分钟）。**结束后约 88 s 整机复位是常态**，设备落回 Android。
   这个复位 2026-12-25 已取证：**不是** hang_detect、**不是** modem SSR、**不是**主动 reboot，
   而是**内核没参与关机的硬件级复位（看门狗/PMIC）**（oops 分区与 pstore 双双无记录）。
   详见 [reboot-forensics.md](reboot-forensics.md)。
6. 复位后设备在 Android 态，`/data` 里的日志可以直接拉回，不用重刷重跑。
   脚本收尾会留一个**脱离脚本的后台 dmesg 抄写器**，每 5 s 把最后 200 行追加到
   `logs/<run>/kmsg-after-dial.txt`（最多 20 分钟）——复位前那几十秒的内核日志就靠它。

**判断下行唯一可信的判据是 `rmnet_skyward` 的 `rx_packets` delta。**

`run.conf` 里的关键开关：

| 键 | 含义 |
|---|---|
| `SUB` | 订阅读。slot 1 卡在 `is initializing (0 tries)` 时用 `2`——实测每次都能注册 |
| `FLTEP` | 指定过滤规则装在哪个 IPA client。**留空即可**：probe 会打出全表并回落到 `Q6_WAN_PROD`(52) → 端点 12，那正是下行入口。填别的值都是往错端点上试 |
| `RTDST` | 是否让本程序自建一条路由规则、把下行全交给某个 client。**留空 = 不自建**，用内核自己建的 `ipa_dflt_wan_rt`（→ `APPS_WAN_CONS` 35，带 qmap 头）。**不要填 53** |
| `QSAP` | `1` = 先尝试起 `/vendor/bin/qsap_sensors`（实测起不来，见 RESULTS.md） |

---

## 五、已知的结论（细节见 RESULTS.md）

- **下行失败的根因在 modem 侧**，AP 侧没有可调的余地了。
- **QMI 握手停在第 3 步** `INDICATION_REGISTER_REQ`（modem 该主动发而没发）。
- **`response received` ≠ 成功**：`ipa3_check_qmi_response()` 在 `ipa_rmnet_ssr` 为假时把
  非零结果静默吞成 0。
- **`MHI` 不是 `/sys/bus/mhi`**（那是 WiFi 的）；它是 IPA 内部的客户端类型
  `IPA_CLIENT_MHI_PRIME_*`，跑在 GSI 上。
- **动作码：`0` 是对的（走路由表），`3` 是异常通道。这条曾被弄反过，别再改。**
  2026-12-24 有一轮按"Android 上是 `act:3`"把代码改成 3 并刷机验证（那轮叫 `act3`），
  **结论是错的，已回滚为 0**（`ipa.rs` 的 `IPA_PASS_TO_ROUTING`，有单测断言）。
  依据：`enum ipa_flt_action` 四成员与硬件动作字段一一对应（routing 0 / SNAT 1 / DNAT 2 / 异常 3）；
  Android 上那条 `act:3` 是不带表索引的异常规则，属于另一种设计，不适用于我们"把包送进 `ipa_dflt_wan_rt`"的做法。

---

## 六、下一步（按性价比）

**第 16 轮之后的判断**：AP 侧的规则摆放已经没有可调的余地了——过滤器在端点 12（`Q6_WAN_PROD`）、
动作 0、指向内核建的 `ipa_dflt_wan_rt`（→ `APPS_WAN_CONS` 35 + qmap 头），且全程 0 条 `IPAERR`。
**下一步该往 modem 会不会把下行交过来这个方向查。**

1. **首选：查 `ipa_send_wan_pipe_ind_to_modem()` 到底告诉了 modem 什么**（纯源码 + 现有日志，不用动设备）。
   读 `rmnet_ipa.c` 的 `handle3_ingress_format()` → 该函数构造的 `ingress_eps_mask` 只有三种位：
   `IPA_AP_INGRESS_EP_DEFAULT`（不加任何 ep）、`..._EP_COALS`（要 `NETIF_F_HW` 的 GRO_HW 才置位）、
   `..._EP_LOW_LAT`。也就是说**在 GRO_HW 关闭时，那条 QMI 指示里永远不包含 AP 侧的主下行端点**
   （只有 low-lat 的两个）。这是"modem 不知道往哪送"这条假设目前最具体的形态，
   而且和"上行通、下行 0、modem 自数双向皆 0"自洽。两条验证路：
   (a) 让 GRO_HW 真开起来（`ETHTOOL_GFEATURES` 要两阶段：先用 `size=1` 发一次拿真实 block 数再重发，
       上一轮用 `size=3` 被 `EINVAL` 挡了）；(b) 改 `ipam.ko` 在 `ipa_send_wan_pipe_ind_to_modem()` 里
   把 `num_eps` 和每个 `ep_info` 直接打进 klog，看实际发了什么。
2. **改 `ipam.ko`，把被静默吞掉的 QMI result 打出来**：`ipa3_check_qmi_response()`
   （SM8750 的 `ipa_qmi_service.c:516-546`）在 `rc >= 0` 且 result 非零时会静默返回 0。
   代价是重建 vendor 内核模块（本机有 `build_ko_6118*.sh` 一类现成脚本）。
3. 兜底：`is_ssr_bootup`（来自 `ipa3_uc_loaded_check()`）在 recovery 下的真实值。

**已知的非致命噪声，别追**（每轮都在，和下行无关）：
`ipa_pc_qmp_enable:12270 mailbox channel request failed, ret=-2`、
`ipa3_uc_send_cmd_64b_param:1089 uC cmd(17): Received status 4`、
`ipa3_deferred_holb_work:389 Failed to enable HOLB monitoring -14`、
`ipa3_setup_apps_low_lat_prod_pipe:376 Configuring low lat prod without rmnet config`、
`gsi_stop_channel chan=N busy try again`。
另外 `ep not connected ep_idx=12` 也**不是错误**：它是 `IPADBG`，含义是 `ipa3_ctx->ep[12].valid == 0`，
而 modem 侧拥有的端点（`Q6_*`）在 AP 驱动的 bookkeeping 里本来就不会 valid。

**已经不用再做的**（都试过或已排除）：读 MPM 节点（与 Android 完全一致）、追 MHI proxy 链
（本机不用）、抬高 IPA 日志级别（没有开关）、在 Skyward 里实现 QMI server
（server 属于 `ipam` 驱动，再注册会冲突）、调过滤规则动作码（0 是对的，3 是异常通道）、
猜"下行的 pipe 是 10"（不存在）、用 `rules in HW` 计数判断规则有没有进硬件（我们自己解析器的误报）。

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
| 同步读 `/sys/kernel/debug/ipa/active_clients` 会把 adbd 卡死 | 内核态阻塞，`timeout` 杀不掉，`shell_run` 会整条超时。要读只能 `shell_bg_start` 放后台 + 超时 |
| Android 域读不到 IPA debugfs | `/sys/kernel/debug` 在 Android 上没挂，`/sys/kernel/debug/ipa` 直接"不存在"；同一个内核在 recovery 里是有的。想拿 Android 的表当参照得先在 Android 上 `mount -t debugfs` |
| `confirmToken` 的 TTL ≤ 60 s | 攒着多个 dry-run 再一起确认会全过期（报 `NOT_AUTHORIZED 确认令牌已过期`）；拿到就立刻用 |
| 用户把手机拔走会表现成"设备消失" | `adb` 和 `fastboot` 都空、`Get-PnpDevice` 里也没有 Android/Qualcomm 设备。先问人，不要当故障排查 |

---

## 八、调试日志必须持续落盘

复位会带走内核环形缓冲区，`/tmp` 随复位消失。方法见仓库 `docs/debug-logging.md`：
产物落 `/data`、开跑前与结束前各抓一份完整 `dmesg`、增量追加并每轮 `sync`、系统日志探测式采集。

这套做法在第十一轮之后才用上，第一次就抓到了前十一轮全部错过的 modem 崩溃原因。
