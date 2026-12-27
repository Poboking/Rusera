//! BeginFlow 训练链 / 训练后 / 回合结束 / 能力提升 handler（自 `begin_flow.rs` 按职责拆出；同属一个 impl）。
#![forbid(unsafe_code)]

use super::*;

impl<C: BeginCallPort, H: BeginHost> BeginFlow<C, H> {
    // ---- 训练链（BeginFlow.kt:1218-1627）-------------------------------

    /// `registerComAble`（`BeginFlow.kt:722-726`）：登记按钮号→训练码，非 CTrain 时通知宿主画按钮。
    pub(super) fn register_com_able(&mut self, com_no: i32, train_code: i32) {
        self.com_able.insert(com_no, train_code);
        if !self.calls.is_ctrain() {
            self.host.on_com_able(train_code, com_no);
        }
    }

    /// `beginTrain`（`BeginFlow.kt:1222-1231`）。
    pub(super) fn step_train_begin(&mut self) -> StateStep {
        self.calls.begin_train_reset();
        self.state = SystemStateCode::TrainCallEventTrain;
        let called = self.call_script("EVENTTRAIN", false, true);
        self.done(
            SystemStateCode::TrainBegin,
            "beginTrain",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("EVENTTRAIN"),
            "Process.cs:2216-2224",
        )
    }

    /// `endCallEventTrain`（`BeginFlow.kt:1233-1258`）：有 nextCom 走 EVENTCOM，否则 SHOW_STATUS。
    pub(super) fn step_train_call_event_train(&mut self) -> StateStep {
        let from = SystemStateCode::TrainCallEventTrain;
        let next = self.calls.next_com();
        if next >= 0 {
            self.state = SystemStateCode::TrainCallEventCom;
            self.calls.set_select_com(next);
            self.calls.set_next_com(0);
            // Process.cs:2233 → :2386：callEventCom 先 UpdateAfterInputCom 清 NOWEX，再派 EVENTCOM。
            self.calls.after_input_com_reset();
            let called = self.call_script("EVENTCOM", false, true);
            self.done(
                from,
                "endCallEventTrain",
                if called { StepOutcome::Called } else { StepOutcome::NotCalled },
                Some("EVENTCOM"),
                "Process.cs:2228-2234",
            )
        } else {
            self.state = SystemStateCode::TrainCallShowStatus;
            let called = self.call_script("SHOW_STATUS", true, false);
            self.done(
                from,
                "endCallEventTrain",
                if called { StepOutcome::Called } else { StepOutcome::NotCalled },
                Some("SHOW_STATUS"),
                "Process.cs:2236-2242",
            )
        }
    }

    /// `endCallShowStatus`（`BeginFlow.kt:1260-1271`）：清 comAble 稀疏表后进 COM_ABLE 扫描。
    pub(super) fn step_train_show_status(&mut self) -> StateStep {
        self.host.reset_com_able();
        self.com_able.clear();
        self.last_called_comable = -1;
        self.last_add_com = -1;
        self.state = SystemStateCode::TrainCallComAbleXX;
        self.done(
            SystemStateCode::TrainCallShowStatus,
            "endCallShowStatus",
            StepOutcome::Continue,
            None,
            "Process.cs:2244-2255",
        )
    }

    /// `endCallComAbleXX`（`BeginFlow.kt:1273-1306`）：扫 COM_ABLE<n>，登记返回非 0 的按钮。
    pub(super) fn step_train_com_able(&mut self) -> StateStep {
        let from = SystemStateCode::TrainCallComAbleXX;
        let count = self.calls.train_name_count();
        // 上一个 COM_ABLE<n> 已返回：RESULT != 0 才登记（Process.cs:2265-2282）。
        if (0..count).contains(&self.last_called_comable)
            && self.calls.train_name(self.last_called_comable).is_some()
        {
            self.last_add_com += 1;
            if self.calls.result() != 0 {
                self.register_com_able(self.last_add_com, self.last_called_comable);
            }
        }
        loop {
            self.last_called_comable += 1;
            if self.last_called_comable >= count {
                // count==0（Train.csv 未装载）时第一次就命中，与原版同形：照常调 SHOW_USERCOM。
                self.state = SystemStateCode::TrainCallShowUserCom;
                let called = self.call_script("SHOW_USERCOM", true, false);
                return self.done(
                    from,
                    "endCallComAbleXX",
                    if called { StepOutcome::Called } else { StepOutcome::NotCalled },
                    Some("SHOW_USERCOM"),
                    "Process.cs:2312-2318",
                );
            }
            if self.calls.train_name(self.last_called_comable).is_none() {
                continue;
            }
            let name = format!("COM_ABLE{}", self.last_called_comable);
            if !self.call_script(&name, false, false) {
                self.last_add_com += 1;
                if self.host.com_able_default() != 0 {
                    self.register_com_able(self.last_add_com, self.last_called_comable);
                }
                continue;
            }
            return self.done(
                from,
                "endCallComAbleXX",
                StepOutcome::Called,
                Some(&name),
                "Process.cs:2283-2311",
            );
        }
    }

    /// `endCallShowUserCom`（`BeginFlow.kt:1308-1337`）：复位后等指令输入，落 Train_WaitInput。
    pub(super) fn step_train_show_user_com(&mut self) -> StateStep {
        // Process.cs:2327：UpdateAfterShowUsercom 在 setWaitInput 之前清 UP/DOWN/LOSEBASE 等。
        self.calls.after_show_user_com_reset();
        let input = self.host.await_user_com_input();
        self.state = SystemStateCode::TrainWaitInput;
        if let Some(input) = input {
            self.calls.set_system_result(input);
            self.user_com_delivered = true;
        }
        StateStep {
            from: SystemStateCode::TrainCallShowUserCom,
            handler: "endCallShowUserCom".to_string(),
            to: self.state,
            outcome: StepOutcome::AwaitInput,
            called_function: None,
            blocker: Some(FlowBlocker {
                kind: BlockerKind::HostInput,
                function: None,
                file: None,
                line: -1,
                pc: -1,
                message: "等待指令选择输入（setWaitInput，Process.cs:2328-2332）".to_string(),
                evidence: "Process.cs:2321-2339".to_string(),
            }),
            evidence: "Process.cs:2321-2339".to_string(),
        }
    }

    /// `trainWaitInput`（`BeginFlow.kt:1371-1443`）：指令号→comAble 反查→EVENTCOM / 训练码→USERCOM。
    pub(super) fn step_train_wait_input(&mut self) -> StateStep {
        let from = SystemStateCode::TrainWaitInput;
        if self.calls.is_ctrain() {
            return StateStep {
                from,
                handler: "trainWaitInput".to_string(),
                to: self.state,
                outcome: StepOutcome::Blocked,
                called_function: None,
                blocker: Some(FlowBlocker {
                    kind: BlockerKind::NotImplemented,
                    function: Some("USERCOM".to_string()),
                    file: None,
                    line: -1,
                    pc: -1,
                    message: "CTrain 的 coms 队列反查（Process.cs:2351-2359）未接；CALLTRAIN 簇未落地".to_string(),
                    evidence: "Process.cs:2351-2359".to_string(),
                }),
                evidence: "Process.cs:2341-2375".to_string(),
            };
        }
        // 交付口径：endCallShowUserCom 已把回车值写进 systemResult，这里读闩锁后的那条提交。
        let input = if self.user_com_delivered {
            self.user_com_delivered = false;
            self.calls.system_result()
        } else {
            match self.host.await_user_com_input() {
                Some(v) => v,
                None => {
                    return StateStep {
                        from,
                        handler: "trainWaitInput".to_string(),
                        to: self.state,
                        outcome: StepOutcome::AwaitInput,
                        called_function: None,
                        blocker: Some(FlowBlocker {
                            kind: BlockerKind::HostInput,
                            function: None,
                            file: None,
                            line: -1,
                            pc: -1,
                            message: "等待指令选择输入（BeginHost.awaitUserComInput == null）".to_string(),
                            evidence: "Process.cs:2341-2375".to_string(),
                        }),
                        evidence: "Process.cs:2341-2375".to_string(),
                    };
                }
            }
        };
        // 宿主渲染下标按钮 ⇒ 反查 comAble；生产 ConsoleBeginHost 口径 ⇒ 输入是训练码本身，走 USERCOM。
        let num: Option<i32> = if self.host.system_result_is_com_able_index()
            && input >= 0
            && input < i32::MAX as i64
        {
            self.com_able
                .get(&(input as i32))
                .copied()
                .filter(|v| *v >= 0)
        } else {
            None
        };
        if let Some(num) = num {
            self.calls.set_select_com(num as i64);
            self.state = SystemStateCode::TrainCallEventCom;
            // Process.cs:2361-2364 → :2386：每次派发 EVENTCOM 前清 NOWEX。
            self.calls.after_input_com_reset();
            let called = self.call_script("EVENTCOM", false, true);
            self.done(
                from,
                "trainWaitInput",
                if called { StepOutcome::Called } else { StepOutcome::NotCalled },
                Some("EVENTCOM"),
                "Process.cs:2344-2349 / :2361-2364",
            )
        } else {
            // Process.cs:2372-2374：先写脚本变量 RESULT 再调 USERCOM（USERCOM.ERB 靠它分派）。
            self.calls.set_result(input);
            self.calls.set_system_result(input);
            self.calls.write_kernel_menu_result(input);
            self.state = SystemStateCode::TrainCallEventComEnd;
            let called = self.call_script("USERCOM", true, false);
            self.done(
                from,
                "trainWaitInput",
                if called { StepOutcome::Called } else { StepOutcome::NotCalled },
                Some("USERCOM"),
                "Process.cs:2366-2373",
            )
        }
    }

    /// `endEventCom`（`BeginFlow.kt:1445-1454`）：EVENTCOM 返回后派 `COM{SELECTCOM}`。
    pub(super) fn step_end_event_com(&mut self) -> StateStep {
        self.state = SystemStateCode::TrainCallComXX;
        let name = format!("COM{}", self.calls.select_com());
        let called = self.call_script(&name, true, false);
        self.done(
            SystemStateCode::TrainCallEventCom,
            "endEventCom",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some(&name),
            "Process.cs:2394-2400",
        )
    }

    /// `endCallComXX`（`BeginFlow.kt:1456-1476`）：RESULT=0 直跳收尾，否则判等待策略后进 SOURCE_CHECK。
    pub(super) fn step_train_call_com_xx(&mut self) -> StateStep {
        let from = SystemStateCode::TrainCallComXX;
        let com_result = self.calls.result();
        if com_result == 0 {
            // Process.cs:2404-2407 直跳 endCallEventComEnd，不经 SOURCE_CHECK，顺带清等待位。
            self.pending_com_end_wait = false;
            self.state = SystemStateCode::TrainCallEventComEnd;
            return self.done(from, "endCallComXX", StepOutcome::Continue, None, "Process.cs:2404-2407");
        }
        // 判定输入只在这一刻准（SELECTCOM 尚未被 SOURCE_CHECK 还原、RESULT 还是本指令返回值）。
        self.pending_com_end_wait =
            self.host.should_wait_after_command(self.calls.select_com() as i32, com_result);
        self.state = SystemStateCode::TrainCallSourceCheck;
        let called = self.call_script("SOURCE_CHECK", true, false);
        self.done(
            from,
            "endCallComXX",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("SOURCE_CHECK"),
            "Process.cs:2409-2410",
        )
    }

    /// `endCallSourceCheck`（`BeginFlow.kt:1478-1493`）：复位后派 EVENTCOMEND，置等待策略。
    pub(super) fn step_train_call_source_check(&mut self) -> StateStep {
        self.calls.after_source_check_reset();
        self.state = SystemStateCode::TrainCallEventComEnd;
        // 置进去的是 endCallComXX 那一刻算好的策略结果（缺省恒真 = 原版口径）。
        self.need_wait_to_event_com_end = self.pending_com_end_wait;
        let called = self.call_script("EVENTCOMEND", false, true);
        self.done(
            SystemStateCode::TrainCallSourceCheck,
            "endCallSourceCheck",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("EVENTCOMEND"),
            "Process.cs:2413-2422",
        )
    }

    /// `endCallEventComEnd`（`BeginFlow.kt:1527-1610`）：临时行早退 / AUTO_SAVE「前」/ CALLTRAINEND / 尾部等待。
    pub(super) fn step_call_event_com_end(&mut self) -> StateStep {
        let from = SystemStateCode::TrainCallEventComEnd;
        // ① 临时行 + 非批量训练 + needCheck ⇒ 复用屏上菜单重等输入。
        if self.host.last_line_is_temporary() && !self.calls.is_ctrain() && self.need_check {
            if self.host.last_line_is_empty() {
                self.host.delete_line(2);
                self.host.print_temporary_line(INVALID_VALUE_TEXT);
            }
            // 置脏世代但不带前移半句，保住旧菜单按钮可点（W8-gen）。
            self.host.mark_generation_updated();
            self.state = SystemStateCode::TrainCallShowUserCom;
            return self.done(
                from,
                "endCallEventComEnd",
                StepOutcome::Continue,
                None,
                "Process.cs:2426-2436（endCallShowUserCom；:2433 updatedGeneration 已接，W8-gen）",
            );
        }
        // ② eraTW AUTO_SAVE=="前"：指令链收尾点内联走 B1 存档链。
        if self.host.auto_save_at_com_end() && self.save_target < 0 {
            self.save_target = AUTO_SAVE_SLOT;
            let text = (self.auto_save_text)();
            self.calls.set_savedata_text(text.clone());
            let ok = self.host.save_to(AUTO_SAVE_SLOT, &text);
            match ok {
                None => {
                    return StateStep {
                        from,
                        handler: "endCallEventComEnd".to_string(),
                        to: self.state,
                        outcome: StepOutcome::Blocked,
                        called_function: None,
                        blocker: Some(FlowBlocker {
                            kind: BlockerKind::HostMissing,
                            function: None,
                            file: None,
                            line: -1,
                            pc: -1,
                            message: "AUTO_SAVE「前」档需要宿主 saveTo（SystemOps.saveData 同源路）——未接线".to_string(),
                            evidence: "Process.cs:2583 / VariableEvaluator.cs:2644-2685（分支属 SkiaX 扩展，TODO(verify)）".to_string(),
                        }),
                        evidence: "裁定报告 Process.cs:1849-1891（本地版无此分支）".to_string(),
                    };
                }
                Some(false) => {
                    self.host.print_error(AUTO_SAVE_ERROR_TEXT1);
                    self.host.print_error(AUTO_SAVE_ERROR_TEXT2);
                    if self.host.read_any_key() {
                        // 保留 save_target=AUTO_SAVE_SLOT：续跑重入本 handler 时跳过存档分支，
                        // 继续清队列与尾部派发。
                        self.host_any_key_wait = true;
                        return self.await_host_input(
                            from,
                            "endCallEventComEnd",
                            "自动存档失败提示后的任意键等待",
                            "Process.cs:2581-2590",
                        );
                    }
                }
                Some(true) => {}
            }
            self.save_target = -1;
            self.calls.clear_commands();
        }
        // ③ CALLTRAIN 队列耗尽的收尾派发。
        if self.calls.is_ctrain() && self.calls.commands_consumed() {
            self.calls.clear_commands();
            if self.call_script("CALLTRAINEND", false, false) {
                self.need_check = false;
                // 状态留在本状态：原版 runSystemProc 循环再进一次，这次 isCTrain 已 false，落尾部。
                return self.done(
                    from,
                    "endCallEventComEnd",
                    StepOutcome::Called,
                    Some("CALLTRAINEND"),
                    "Process.cs:2437-2448",
                );
            }
            // 目标缺失（force=false）：原版不 return，继续落尾部。
        }
        // 尾部 Process.cs:2449-2455。
        self.need_check = true;
        if self.need_wait_to_event_com_end {
            self.need_wait_to_event_com_end = false;
            if self.host.read_any_key() {
                // 进程内宿主在这里阻塞等键；无头宿主返回 true，须挂起 AwaitInput 并保留
                // state=TrainCallEventTrain：提交任意键后直接进入下一状态 handler。
                self.host_any_key_wait = true;
                self.state = SystemStateCode::TrainCallEventTrain;
                return self.await_host_input(
                    from,
                    "endCallEventComEnd",
                    "指令收尾后的任意键等待（Process.cs:2449-2455）",
                    "Process.cs:2449-2455",
                );
            }
        }
        self.state = SystemStateCode::TrainCallEventTrain;
        self.done(
            from,
            "endCallEventComEnd",
            StepOutcome::Continue,
            None,
            "Process.cs:2449-2455 → 2226-2242",
        )
    }

    /// `doTrain`（`BeginFlow.kt:1612-1627`）：复位 + 写 SELECTCOM + 派 EVENTCOM。
    pub(super) fn step_train_do_train(&mut self) -> StateStep {
        self.calls.after_show_user_com_reset();
        self.calls.set_select_com(self.do_train_select_com);
        self.calls.after_input_com_reset();
        self.state = SystemStateCode::TrainCallEventCom;
        let called = self.call_script("EVENTCOM", false, true);
        self.done(
            SystemStateCode::TrainDoTrain,
            "doTrain",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("EVENTCOM"),
            "Process.cs:2377-2382",
        )
    }

    // ---- 训练后 / 回合结束 / 能力提升（BeginFlow.kt:1633-1808）-----------

    /// `beginAfterTrain`（`BeginFlow.kt:1633-1655`）。
    pub(super) fn step_after_train(&mut self) -> StateStep {
        // Process.cs:2460：CTrain 且队列非空时什么都不做（状态停在 AfterTrain_Begin）。
        if self.calls.is_ctrain() && self.calls.clear_commands() {
            return self.done(
                SystemStateCode::AfterTrainBegin,
                "beginAfterTrain",
                StepOutcome::Continue,
                None,
                "Process.cs:2458-2465",
            );
        }
        self.state = SystemStateCode::Normal;
        let called = self.call_script("EVENTEND", true, true);
        if called {
            if let Some(step) = self.begin_at_script_return(
                SystemStateCode::AfterTrainBegin,
                "beginAfterTrain",
                Some("EVENTEND"),
                "Process.cs:2458-2466 / ProcessState.cs:352-362",
            ) {
                return step;
            }
        }
        self.done(
            SystemStateCode::AfterTrainBegin,
            "beginAfterTrain",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("EVENTEND"),
            "Process.cs:2458-2466",
        )
    }

    /// `beginTurnend`（`BeginFlow.kt:1657-1683`）。
    pub(super) fn step_turnend(&mut self) -> StateStep {
        // Process.cs:2532：CTrain 且队列非空时什么都不做。
        if self.calls.is_ctrain() && self.calls.clear_commands() {
            return self.done(
                SystemStateCode::TurnendBegin,
                "beginTurnend",
                StepOutcome::Continue,
                None,
                "Process.cs:2530-2537",
            );
        }
        // 状态在 EVENTTURNEND 脚本体执行前同步置 Normal（同 stepTitle 口径），
        // 保证脚本内 BEGIN SHOP 判 calledWhenNormal 时状态正确。
        self.state = SystemStateCode::Normal;
        let called = self.call_script("EVENTTURNEND", true, true);
        if called {
            if let Some(step) = self.begin_at_script_return(
                SystemStateCode::TurnendBegin,
                "beginTurnend",
                Some("EVENTTURNEND"),
                "Process.cs:2530-2538 / ProcessState.cs:352-362",
            ) {
                return step;
            }
        }
        self.done(
            SystemStateCode::TurnendBegin,
            "beginTurnend",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("EVENTTURNEND"),
            "Process.cs:2530-2538",
        )
    }

    /// `beginAblup`（`BeginFlow.kt:1685-1700`）。
    pub(super) fn step_ablup_begin(&mut self) -> StateStep {
        if self.calls.is_ctrain() && self.calls.clear_commands() {
            return self.done(
                SystemStateCode::AblupBegin,
                "beginAblup",
                StepOutcome::Continue,
                None,
                "Process.cs:2468-2475",
            );
        }
        self.state = SystemStateCode::AblupCallShowJuel;
        let called = self.call_script("SHOW_JUEL", true, false);
        self.done(
            SystemStateCode::AblupBegin,
            "beginAblup",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("SHOW_JUEL"),
            "Process.cs:2468-2476",
        )
    }

    /// `endCallShowJuel`（`BeginFlow.kt:1702-1710`）。
    pub(super) fn step_ablup_show_juel(&mut self) -> StateStep {
        self.state = SystemStateCode::AblupCallShowAblupSelect;
        let called = self.call_script("SHOW_ABLUP_SELECT", true, false);
        self.done(
            SystemStateCode::AblupCallShowJuel,
            "endCallShowJuel",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("SHOW_ABLUP_SELECT"),
            "Process.cs:2478-2482",
        )
    }

    /// `endCallShowAblupSelect`（`BeginFlow.kt:1712-1727`）：进 ABLUP 等待输入。
    pub(super) fn step_ablup_show_select(&mut self) -> StateStep {
        self.state = SystemStateCode::AblupWaitInput;
        StateStep {
            from: SystemStateCode::AblupCallShowAblupSelect,
            handler: "endCallShowAblupSelect".to_string(),
            to: self.state,
            outcome: StepOutcome::AwaitInput,
            called_function: None,
            blocker: Some(FlowBlocker {
                kind: BlockerKind::HostInput,
                function: None,
                file: None,
                line: -1,
                pc: -1,
                message: "等待能力提升选择输入（setWaitInput，Process.cs:2486）".to_string(),
                evidence: "Process.cs:2484-2488".to_string(),
            }),
            evidence: "Process.cs:2484-2488".to_string(),
        }
    }

    /// `ablupWaitInput`（`BeginFlow.kt:1729-1781`）：0..=99 调 ABLUP<n>，否则 USERABLUP。
    pub(super) fn step_ablup_wait(&mut self) -> StateStep {
        let from = SystemStateCode::AblupWaitInput;
        let input = match self.host.await_ablup_input() {
            Some(v) => v,
            None => {
                return StateStep {
                    from,
                    handler: "ablupWaitInput".to_string(),
                    to: self.state,
                    outcome: StepOutcome::AwaitInput,
                    called_function: None,
                    blocker: Some(FlowBlocker {
                        kind: BlockerKind::HostInput,
                        function: None,
                        file: None,
                        line: -1,
                        pc: -1,
                        message: "等待能力提升选择输入（BeginHost.awaitAblupInput == null）".to_string(),
                        evidence: "Process.cs:2490-2510".to_string(),
                    }),
                    evidence: "Process.cs:2490-2510".to_string(),
                };
            }
        };
        if (0..=99).contains(&input) {
            self.state = SystemStateCode::AblupCallAblupXX;
            let name = format!("ABLUP{input}");
            let called = self.call_script(&name, false, false);
            if called {
                self.done(from, "ablupWaitInput", StepOutcome::Called, Some(&name), "Process.cs:2492-2496")
            } else {
                // Process.cs:2496-2502：无效值 → 删键入回显行 + 提示 + 置脏 + 重显选择等输入。
                self.host.delete_line(1);
                self.host.print_temporary_line(INVALID_VALUE_TEXT);
                self.host.mark_generation_updated();
                self.state = SystemStateCode::AblupWaitInput;
                self.done(
                    from,
                    "ablupWaitInput",
                    StepOutcome::AwaitInput,
                    Some(&name),
                    "Process.cs:2496-2502",
                )
            }
        } else {
            // Process.cs:2506-2508：RESULT=systemResult 后调 USERABLUP（按 RESULT 分派）。
            self.calls.set_result(input);
            self.calls.set_system_result(input);
            self.calls.write_kernel_menu_result(input);
            self.state = SystemStateCode::AblupCallAblupXX;
            let called = self.call_script("USERABLUP", true, false);
            self.done(
                from,
                "ablupWaitInput",
                if called { StepOutcome::Called } else { StepOutcome::NotCalled },
                Some("USERABLUP"),
                "Process.cs:2504-2509",
            )
        }
    }

    /// `endCallAblupXX`（`BeginFlow.kt:1783-1808`）：临时行收尾回菜单，否则回 Ablup_Begin。
    pub(super) fn step_ablup_call(&mut self) -> StateStep {
        if self.host.last_line_is_temporary() {
            if self.host.last_line_is_empty() {
                self.host.delete_line(2);
                self.host.print_temporary_line(ABLUP_INVALID_VALUE_RAW);
            }
            // 置位在空行判定之外、临时行门之内（:2521 原文位置，照抄）。
            self.host.mark_generation_updated();
            self.state = SystemStateCode::AblupCallShowAblupSelect;
        } else {
            self.state = SystemStateCode::AblupBegin;
        }
        self.done(
            SystemStateCode::AblupCallAblupXX,
            "endCallAblupXX",
            StepOutcome::Continue,
            None,
            "Process.cs:2512-2528",
        )
    }
}
