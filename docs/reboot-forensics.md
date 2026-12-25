# xuanyuan 复位原因 — 取证结论

> **这份文件是取证过程与结论，原始 dump 不在本仓库。** 文中提到的 `oops-rec/rec0..6.txt`、
> `rd-oops.sh`、`an-oops2.py`、`oops.bin`（16 MB 原始副本）等，都在做取证那台开发机的
> 临时目录里，**没有提交**。换机器时要重新采集：方法与脚本见本文 §5，只读手段是
> `dd if=/dev/mtd0`（oops 分区经 block2mtd 暴露为 mtd0，8 槽 × 2 MB），不要碰 `/dev/block/by-name/*`。

设备 `22ddc3a6`（小米 15 Ultra / xuanyuan，SM8750）。本轮对象：**2026-12-25 02:32:42 CST 那次整机复位**
（最近一轮 `20261224-182902-le` dial 结束约 88 s 后）。取证时设备已在 Android(system) 域，全程只读，
未改代码、未刷机、未重启设备。

---

## 0. 结论（一句话）

**不是 hang_detect、不是 modem SSR、不是用户态主动 reboot。**
那次复位没有走内核任何一条 `kmsg_dump` 路径（mtdoops 与 pstore 都没有留下任何记录），
而同一台机器上「干净 reboot」和「上一个 recovery 会话的 reboot」都**确实**留下了记录。
所以它是**内核没有参与关机的硬件级复位（看门狗 / PMIC 级）**；唯一指向成因的崩溃元数据是
`vendor.minidump.crash_reason=kpanic`，即**内核 panic 之后 panic 现场的落盘没有完成，被硬件看门狗收走**。
→ 归类为 **(a) 内核 panic，终止方式是 (b) 硬件看门狗 bite**；**(c) SSR 与 (d) 主动 reboot 已排除**。

---

## 1. 已实测确认（可直接引用，不需要再验）

### 1.1 复位时刻

两个独立来源互校，复位发生在 **2026-12-25 02:32:42 CST**：

- `logcat -b events`：`12-25 02:32:47.701 I/boot_progress_start( 1819): 5499`
  → 新内核启动于 02:32:47.701 − 5.499 s ≈ **02:32:42.2**
- 取证时 `date` = `Fri Dec 25 02:40:18 CST 2026`，`/proc/uptime` = `456.74`
  → 启动于 02:40:18 − 456.74 s ≈ **02:32:41.3**

上一轮 dial 的收尾时间（设备端 `run.log`，73132 B，比本地 `pulled-le-run.log` 多出的尾部）：

```
stopped dial=1444 live=1416 watch=1427 log=1418
kernel buffer at end: 8638 lines -> dmesg-full-at-end.txt
dmesg-live lines=740 ipa-watch lines=362 logcat lines=24500
=== dial-pmstats done (connected=yes) ===
Thu Dec 24 18:31:14 UTC 2026
```

`18:31:14 UTC` = `02:31:14 CST`。**复位 = dial 脚本退出后 88 s**，与「结束后 1~2 分钟复位」的观察一致。
恢复域侧日志在 02:31:14 之后没有任何采样（脚本已把 logcat/dmesg 采样器 kill 掉），所以
**02:31:14 → 02:32:42 这 88 s 在设备端没有内核日志留存**——这是本次取证最大的缺口，见 §3。

### 1.2 启动原因登记

```
[ro.boot.bootreason]: [bootloader]
[sys.boot.reason]: [bootloader]
[sys.boot.reason.last]: [bootloader]
[persist.sys.boot.reason.history]: [bootloader,1798137168
                                    recovery,1798135409
                                    bootloader,1798134601
                                    bootloader,1798130862]
[vendor.minidump.crash_reason]: [kpanic]
[vendor.minidump.is.valid]: [1]
[ro.boot.ramdump]: [disable]
[persist.vendor.ssr.enable_ramdumps]: [1]
```

`1798137168` = `18:32:48 UTC` = `02:32:48 CST`，即启动后约 6 s 该属性被写入 → 对应**本次**启动，
reason 为泛化的 `bootloader`（不是 `watchdog`、不是 `kernel_panic`、不是 `userrequest`）。
`ro.boot.ramdump=disable` 解释了为什么 `/data/vendor/ramdump` 里没有 minidump ELF。

`/proc/cmdline` 相关部分（原文）：

```
bootinfo.pureason=0x20001 bootinfo.pdreason=0x2
block2mtd.block2mtd=/dev/block/by-name/oops,2097152,0 mtdoops.mtddev=0 mtdoops.record_size=2097152
mtdoops.dump_oops=1 printk.always_kmsg_dump=1 mtdoops.boot_mode=0 mtdoops.boot_index=450
bootmonitor.devname=/dev/block/by-name/blackbox bootmonitor.bootmode=normal bootmonitor.blackbox=1001
```

### 1.3 pstore / last_kmsg：空

```
=== pstore ls ===
total 0
=== /proc/last_kmsg ===
ls: /proc/last_kmsg: No such file or directory
```

pstore 已挂载（`pstore on /sys/fs/pstore type pstore (rw,seclabel,nosuid,nodev,noexec,relatime)`），
后端是 ramoops（`/sys/module/pstore/parameters/backend = ramoops`）。ramoops 参数：

```
/sys/module/ramoops/parameters/console_size = 2097152
/sys/module/ramoops/parameters/pmsg_size    = 2097152
/sys/module/ramoops/parameters/mem_address  = 2739929088     (= 0xA3500000)
/sys/module/ramoops/parameters/mem_size     = 4194304
/sys/module/ramoops/parameters/max_reason   = 2              (= KMSG_DUMP_OOPS，含 panic)
```

`max_reason=2` 意味着 ramoops **应当**记录 panic。空 → 那一刻没有 panic 现场被写进 ramoops。
注意 pstore 记录可能被开机服务读走后 unlink（`init.svc.vendor.ss_ramdump: running`、
`vendor.qspa-service: running` 都在跑），所以「pstore 空」单独不足以定论 —— 决定性证据是 §1.4。

### 1.4 oops 分区（mtdoops）——决定性证据

`oops` 分区经 block2mtd 暴露为 `mtd0`，8 槽 × 2 MB：

```
mtd0: 01000000 00200000 "block2mtd: /dev/block/by-name/oops"
/sys/class/mtd/mtd0/size = 16777216
/sys/class/mtd/mtd0/erasesize = 2097152
[    2.257639] mtdoops: Attached to MTD device 0
```

只读 dump 后逐槽解析（脚本 `rebootdiag/rd-oops.sh`，本地分析 `an-oops2.py`，抽取文本留在
`_scratch_build/oops-rec/rec0..6.txt`；原始 16 MB 副本已从设备删除）。
7 份格式化「oops report」，第 8 槽 `rec7` **整片 0xFF = 从未写入**：

| rec | Boot_Index | Oops_Index | BOOT MODE | 结束时刻 | 结束方式（LAST KMSG 尾部实测） |
|---|---|---|---|---|---|
| rec0 | 440 | 369 | normal | 12-24 20:54:32 | 干净 reboot → `mtdoops_do_dump reason = 5` |
| rec1 | 442 | 370 | normal | 21:28:37 | 干净 reboot |
| rec2 | 443 | 371 | **recovery** | 21:38:53 | 干净 `reboot,shell`（见 §2.2） |
| rec3 | 444 | 372 | normal | 21:59:22 | 干净 reboot |
| rec4 | 445 | 373 | normal | 12-25 01:48:02 | 干净 reboot |
| rec5 | 446 | 374 | normal | 01:53:44 | 干净 reboot |
| rec6 | 448 | 375 | normal | 02:21:57 | 干净 `reboot,bootloader` |
| rec7 | — | — | — | — | **整片 0xFF，从未写入** |

`/sys/module/mtdoops/parameters/boot_index = 450`（本次启动）。

**关键对比**：`mtdoops.dump_oops=1` + `printk.always_kmsg_dump=1`，所以**每一次**经内核关机的
重启都会在 oops 分区留下一条 `reason = 5` 的记录 —— 包括 rec2 那次 **recovery 域**的 reboot，
也包括 rec6 那次 Android 域的 reboot。**而本次 02:32:42 的复位一条都没有留下，且空槽就是下一个
待写槽（rec7）。** 结论：这次复位**没有经过内核的 `kmsg_dump`**，即内核既没执行
`kernel_restart()`，也没有跑到 panic 的落盘回调。

### 1.5 排除 modem / 子系统 SSR

```
/data/vendor/ramdump        : mcrash_history(131 B，内容全 0x00，mtime 02:32)、me(fifo)、bluetooth/(空)
/data/vendor/ssrdump        : 空
/data/vendor/bsplog/modem/ssr_dump : 空
/data/vendor/bsplog/other/ssr_dump : 只有一个 2026-12-23 16:04 的旧 zip（不是本次）
/data/tombstones            : 最新 tombstone_08 = 2026-12-17（与本次无关）
/data/system/dropbox        : 无 panic / watchdog / kernel 条目；SYSTEM_BOOT 最新为 12-24 22:04
```

`mcrash_history` 全 0 → 没有 modem 崩溃计数。没有任何 SSR dump、没有 modem 断言记录。
→ **(c) 「modem/子系统 SSR 连锁导致 SoC 复位」不成立。**

### 1.6 排除「用户态进程主动 reboot」和两处 SIGABRT 误报

- 恢复域在 02:31:14 后**没有任何脚本或进程在跑**（dial 脚本末尾 `kill $DIALPID … $QPID`，
  无 rmmod、无 reboot、无 powerctl；脚本尾部见 `dial-pmstats.sh:397-401`）。
- logcat crash buffer 里那两条 `init` SIGABRT 是**良性、每次开机都出现**的厂商脚本自尽，
  与复位无关（详见 §2.1）。

### 1.7 复位前恢复域已知的内核状态（最后可见）

`run.log` / `dmesg-live.txt` 里与 IPA/GSI 相关的异常（都是 dial 期间留下的，复位前 1~2 分钟）：

```
[  318.408169] ipa ipa_pc_qmp_enable:12270 mailbox channel request failed, ret=-2
[  318.408192] ipa ipa3_uc_send_cmd_64b_param:1089 uC cmd(17): Received status 4, Expected status 0
[  318.408197] ipa ipa3_deferred_holb_work:389 Failed to enable HOLB monitoring -14
[  324.829372] ipa ipa_put_rt_tbl:2154 lookup failed
[  318.236950] gsi soc:qcom,msm_gsi: gsi_stop_channel:3679 chan=14 busy try again   （多次重复）
[  324.766126] skyward: cellular: rx-gro-hw: could not be turned on (… rmnet_ipa0: Invalid argument (os error 22) …)
[  429.025023] hang_detect: hang_detect thread counts down 2147483647:2147483647, status 0.[2026-12-24 18:30:54]
```

`status 0` + 倒计时 `2147483647` = **恢复域里 hang_detect 未武装**。

---

## 2. 对你（父会话）两个问题的直接回答

### 2.1 (a) 是不是 hang_detect 判定线程卡死后主动触发？——**不是**

你的观察（每份 Android 记录在复位前都有 `counts down 4:4, status 1` → MPSS BEFORE_SHUTDOWN →
`mtdoops_do_dump reason=5`）**现象为真，但因果链反了**。以 rec6 为例，实测时序：

```
<3>[ 1106.912148][  T906] hang_detect: hang_detect thread counts down 4:4, status 1.[2026-12-24 18:21:50]
...
<11>[ 1111.376819][  T256]  Received sys.powerctl='reboot,bootloader' from pid: 11584 (/system/bin/reboot)
<11>[ 1111.376854][  T256] init: Received sys.powerctl='reboot,bootloader' from pid: 11584 (/system/bin/reboot)
<14>[ 1111.380509][    T1] init: Reboot start, reason: reboot,bootloader, reboot_target: bootloader
<6> [ 1111.465319][ T3352] ipa-wan ipa3_lcl_mdm_ssr_notifier_cb:3984 IPA received MPSS BEFORE_SHUTDOWN
<6> [ 1111.523241][ T3352] ipa-wan ipa3_lcl_mdm_ssr_notifier_cb:4014 IPA BEFORE_SHUTDOWN handling is complete
<14>[ 1114.443129][    T1] init: Reboot ending, jumping to kernel
<3> [ 1114.443370][    T1] mtdoops: mtdoops_do_dump start , count = 375 , page = 6, reason = 5, dump_count = 1
```

- `hang_detect … counts down 4:4, status 1` 是它的**周期性状态打印**，不是触发。证据：它在 rec2 里
  以 `2147483647:2147483647, status 0` 每约 30 s 打一次（16 次）；在 Android 里按别的间隔打。
- 真正的复位来源是**用户态 `/system/bin/reboot`**：`Received sys.powerctl='reboot,bootloader'`。
  与 `hang_detect` 那次打印相隔 4.5 s（rec1 相隔 15 s、rec5 相隔 10 s）——是操作流程里的
  「reboot 进 recovery」，不是看门狗。
- `MPSS BEFORE_SHUTDOWN` 出现在 `reboot` **之后**，是 IPA 收到 modem 关机的通知（关机副作用），
  不是 SSR，也不是触发源。
- 卡住的线程/调用链：**没有任何 hang_detect 判定记录**（没有 `hang_detect: … hang …` 一类判定行），
  所以这个问题不成立，也就没有「卡住的线程」可指。

**对本轮这次复位**：恢复域里 hang_detect 未武装（§1.7），且连一条 mtdoops 记录都没有 →
hang_detect 这条路被双重排除。

### 2.2 (b) rec2 那份 recovery 记录为什么没有 countdown，它是因何复位的？——**因为 hang_detect 在恢复域未武装；它是被干净地 `reboot` 掉的**

rec2（Boot_Index 443，`BOOT MODE:recovery`，内含 `comm="skyward"`，结束于 21:38:53）尾部实测：

```
<11>[  607.437986][  T439]  Received sys.powerctl='reboot,shell' from pid: 3767 (/system/bin/reboot)
<14>[  607.438101][    T1] init: Reboot start, reason: reboot,shell, reboot_target: shell
<12>[  607.835707][    T1] init: powerctl_shutdown_time_ms:397:0
<14>[  607.835912][    T1] init: Reboot ending, jumping to kernel
<3> [  607.857965][    T1] mtdoops: mtdoops_do_dump start , count = 371 , page = 2, reason = 5, dump_count = 1
```

- 没有 countdown：hang_detect 由 Android 侧的东西武装；恢复域里它保持
  `2147483647:2147483647, status 0`（未武装），只打印不动作。
- 复位原因：**用户态 `/system/bin/reboot`（`reboot,shell`）**，`powerctl_shutdown_time_ms:397`
  且耗时仅 397 ms → 干净关机。**不是 modem SSR**（无 SSR dump、无 BEFORE_SHUTDOWN、无 mcrash 计数）。
  这次关机也顺带证明：**恢复域里的 reboot 是会留下 mtdoops 记录的**。

**这正是本次复位的判据**：上一个恢复域会话 reboot 留了记录（rec2），本次没留（rec7 空槽）→
本次不是 reboot，是硬件级复位。

---

## 3. 仍是推断的部分（不要当结论引用）

1. **「内核 panic 了，但落盘没完成，被硬件看门狗收走」** —— 这是**推断**，依据是：
   `vendor.minidump.crash_reason=kpanic` + `is.valid=1`（说明 ABL/minidump 侧确实看到了 kernel panic
   标记），却没有任何 kmsg_dump 产物（§1.4）。二者只能用「panic 标记写成功、但 panic 上下文的
   flash 落盘没跑完，最终由硬件看门狗/PMIC 复位」来解释（block2mtd→UFS 在 panic 上下文里写不进去
   是常见现象）。
   **未证伪的另一解释**：`vendor.minidump.crash_reason` 可能是更早某次崩溃遗留的陈旧值，
   本次复位压根没有 panic（纯看门狗 bite）。**现有证据无法区分这两者。**
2. **`bootinfo.pureason=0x20001` / `pdreason=0x2` 的具体含义**：未能解码到确定的 PMIC PON 原因码。
   `/sys/module/pmic_pon_log`、`qcom_pon`、`qcom_reboot_reason`、`reboot_mode` 在 Android 域
   **都没有 `parameters/` 目录**，`/sys/kernel/debug/pmic_pon_log` 不存在，所以拿不到
   「KPDPWR / RESIN / WDOG / warm-reset」这些可直接定性的 PON 位。
3. **boot_index 空号**：记录编号是 440,442,443,444,445,446,448，**441 与 447 缺号**；本次启动是 450。
   若 `boot_index` 每次启动 +1（观察支持此说），则 449 = 本次恢复域会话、450 = 当前 Android。
   那么 441 与 447 两次启动同样「没有留下 kmsg dump」→ **同样的复位签名历史上已经出现过两次**，
   不是孤例。但 `boot_index` 的确切递增时机未在源码层确认，这条按**观察**看待。
4. **为什么是「dial 结束后 88 s」**：这 88 s 恢复域无日志，不知道内核在做什么。最可能是
   屏幕灭 → 系统 suspend，半初始化的 IPA/GSI/modem 事务在 suspend 路径上卡住 → 看门狗。
   **纯属推断，没有证据。**
5. 复位前可见的 IPA/GSI 异常（§1.7）是**嫌疑区**，不是已证明的 panic 原因。

---

## 4. 下一步需要的证据（按性价比）

1. **读 `blackbox` 分区**（最直接）：`bootmonitor.devname=/dev/block/by-name/blackbox`、
   `bootmonitor.blackbox=1001`，bootmonitor 存的是启动事件与崩溃原因。当前 **MCP 红线（R3 / by-name
   禁读）挡住**，需要人工授权后只读 dump。这一份很可能直接给出 panic 原因或看门狗位。
2. **让 minidump 落盘**：本次 `ro.boot.ramdump=disable`、`persist.vendor.ssr.enable_ramdumps=1`
   但 dump 目录为空。下一轮前把 `ro.boot.ramdump` 改成允许（需动 boot cmdline，属刷机范畴，
   需另行授权），才能拿到 `minidump` ELF 里的 panic 现场。
3. **补上复位前 88 s 的内核日志**：dial 脚本结束时不要 kill 掉 dmesg 采样器，让它一直追加到
   `/data`（脚本里 `kill $LIVEPID $WATCHPID $LOGPID` 那一行之后要继续跑），这样下一次复位
   能直接看到最后几十行。
4. 若要判定 hang_detect 是否参与，可在恢复域显式读 hang_detect 的 `status` 并记录（当前已知
   `status 0`，即未武装）。

---

## 5. 取证痕迹（设备侧，只读）

全部落在 `/data/local/tmp/skyward-debug/rebootdiag/`（脚本 + 文本输出）：
`rd-recon.sh`/`recon.txt`、`rd-recon2.sh`/`p2.txt`、`rd-recon3.sh`/`p3.txt`、`rd-recon4.sh`/`p4.txt`、
`rd-recon5.sh`/`p5.txt`、`rd-recon6.sh`/`p6.txt`、`rd-recon7.sh`/`p7.txt`、`rd-oops.sh`。
未改任何代码、未写任何分区、未重启设备。`/dev/mtd0` 只做了一次只读 `dd`（16 MB），
分析完已从设备删除原始副本。

本地留档：`_scratch_build/oops.bin`（16 MB 原始副本）、`_scratch_build/oops-rec/rec0..6.txt`
（逐槽抽出的报告文本）、`_scratch_build/rd-p*.txt`。
