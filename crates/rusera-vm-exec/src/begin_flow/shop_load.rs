//! BeginFlow 商店链 / 自动存档 / 读档三态 / 存档读档界面 handler 与阻塞步构造 helper（自 `begin_flow.rs` 按职责拆出）。
#![forbid(unsafe_code)]

use super::*;

impl<C: BeginCallPort, H: BeginHost> BeginFlow<C, H> {
    // ---- 商店链（BeginFlow.kt:1814-2105）---------------------------------

    /// `beginShop`（`BeginFlow.kt:1814-1829`）：CTrain 且清命令成功则早返回；
    /// 否则进 `Shop_CallEventShop` 跑 EVENTSHOP（事件，force=false）。
    pub(super) fn step_shop_begin(&mut self) -> StateStep {
        let from = SystemStateCode::ShopBegin;
        if self.calls.is_ctrain() && self.calls.clear_commands() {
            return self.done(from, "beginShop", StepOutcome::Continue, None, "Process.cs:2540-2550");
        }
        self.state = SystemStateCode::ShopCallEventShop;
        let called = self.call_script("EVENTSHOP", false, true);
        self.done(
            from,
            "beginShop",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("EVENTSHOP"),
            "Process.cs:2540-2551",
        )
    }

    /// `endCallEventShop`（`BeginFlow.kt:1844-1857`）：saveTarget>=0 是自动存档入口闸；
    /// 否则按宿主自动存档开关 + calledWhenNormal 决定走 SYSTEM_AUTOSAVE 还是直接收尾。
    pub(super) fn step_shop_event_shop(&mut self) -> StateStep {
        let from = SystemStateCode::ShopCallEventShop;
        if self.save_target >= 0 {
            return self.end_auto_save(
                from,
                "endCallEventShop",
                "Process.cs:2592-2601（入口闸，见交付 TODO(verify)）",
            );
        }
        self.save_target = -1;
        if self.host.auto_save() && self.called_when_normal {
            return self.begin_auto_save_step(from);
        }
        self.state = SystemStateCode::AutoSaveSkipped;
        self.end_auto_save_call_save_info_step(
            from,
            "endCallEventShop",
            "Process.cs:2561-2562 / :2581-2601",
        )
    }

    /// `beginAutoSave`（`BeginFlow.kt:1876-1890`）：先试 SYSTEM_AUTOSAVE；缺失则置
    /// saveTarget=99、写 SAVEDATA_TEXT、跑 SAVEINFO；SAVEINFO 也缺失则当场落盘收尾。
    pub(super) fn begin_auto_save_step(&mut self, from: SystemStateCode) -> StateStep {
        if self.call_script("SYSTEM_AUTOSAVE", false, false) {
            self.state = SystemStateCode::AutoSaveCallUniqueAutosave;
            return self.done(
                from,
                "beginAutoSave",
                StepOutcome::Called,
                Some("SYSTEM_AUTOSAVE"),
                "Process.cs:2565-2571",
            );
        }
        self.save_target = AUTO_SAVE_SLOT;
        let text = (self.auto_save_text)();
        self.calls.set_savedata_text(text);
        self.state = SystemStateCode::AutoSaveCallSaveInfo;
        if self.call_script("SAVEINFO", false, false) {
            return self.done(
                from,
                "beginAutoSave",
                StepOutcome::Called,
                Some("SAVEINFO"),
                "Process.cs:2572-2578",
            );
        }
        self.end_auto_save_call_save_info_step(
            from,
            "beginAutoSave",
            "Process.cs:2565-2578 / :2581-2601",
        )
    }

    /// `endCallSaveInfo`（`BeginFlow.kt:1906-1946`）：saveTarget==99 时真正落盘；
    /// 宿主缺 saveTo 能力 → BLOCKED（不转态）；落盘失败打双行错误并等键；随后清 saveTarget
    /// 并走 `endAutoSave`。
    pub(super) fn end_auto_save_call_save_info_step(
        &mut self,
        from: SystemStateCode,
        handler: &str,
        evidence: &str,
    ) -> StateStep {
        if self.save_target == AUTO_SAVE_SLOT {
            let saved = self.calls.savedata_text();
            match self.host.save_to(AUTO_SAVE_SLOT, &saved) {
                None => {
                    return self.blocked_host_missing(
                        from,
                        handler,
                        "存档宿主 saveTo 未接（Process.cs:2581-2590）",
                        "Process.cs:2581-2590",
                    );
                }
                Some(false) => {
                    self.host.print_error(AUTO_SAVE_ERROR_TEXT1);
                    self.host.print_error(AUTO_SAVE_ERROR_TEXT2);
                    if self.host.read_any_key() {
                        // 宿主不能内联阻塞：先标记存档目标已处理，再挂起等任意键。
                        // 续跑重入本 handler 时不会重试 saveTo，直接收口到 endAutoSave。
                        self.save_target = -1;
                        self.host_any_key_wait = true;
                        return self.await_host_input(
                            from,
                            handler,
                            "自动存档失败提示后的任意键等待",
                            "Process.cs:2581-2590",
                        );
                    }
                }
                Some(true) => {}
            }
        }
        self.save_target = -1;
        self.end_auto_save(from, handler, evidence)
    }

    /// `endCallShowShop`（`BeginFlow.kt:1948-1963`）：切 Shop_WaitInput 并交还宿主等输入。
    pub(super) fn step_shop_show(&mut self) -> StateStep {
        self.state = SystemStateCode::ShopWaitInput;
        self.await_host_input(
            SystemStateCode::ShopCallShowShop,
            "endCallShowShop",
            "商店菜单已显示，等待选择（setWaitInput，Process.cs:2603-2607）",
            "Process.cs:2603-2607",
        )
    }

    /// `shopWaitInput`（`BeginFlow.kt:2001-2065`）：取商店输入 → 商品模型判定
    /// （在售且扣款成功 → EVENTBUY；钱不够/售罄 → 临时行提示重等；越界 → 写 RESULT 跑 USERSHOP）。
    pub(super) fn step_shop_wait(&mut self) -> StateStep {
        let from = SystemStateCode::ShopWaitInput;
        let Some(input) = self.host.await_shop_input() else {
            return self.await_host_input(
                from,
                "shopWaitInput",
                "等待商店选择输入（Process.cs:2609-2640）",
                "Process.cs:2609-2640",
            );
        };
        self.calls.set_system_result(input);

        // 模型借用在本块内结束，避免与后续 self.host/self.calls 可变调用冲突。
        enum ShopWaitDecision {
            Buy,
            NoMoney,
            OutOfStock,
            UserShop,
        }
        let decision = {
            let Some(model) = self.host.shop_host_model() else {
                return self.blocked_host_missing(
                    from,
                    "shopWaitInput",
                    "ItemSales/BuyItem 属宿主商品模型（Process.cs:2611-2639）；BeginHost.shopHostModel 未接",
                    "Process.cs:2609-2640",
                );
            };
            let max = model.max_shop_item();
            if input >= 0 && input < max {
                let no = input;
                if model.item_sales(no) {
                    if model.buy_item(no) {
                        ShopWaitDecision::Buy
                    } else {
                        ShopWaitDecision::NoMoney
                    }
                } else {
                    ShopWaitDecision::OutOfStock
                }
            } else {
                model.write_result(input);
                self.calls.set_result(input);
                ShopWaitDecision::UserShop
            }
        };

        match decision {
            ShopWaitDecision::Buy => {
                self.state = SystemStateCode::ShopCallEventBuy;
                let called = self.call_script("EVENTBUY", false, true);
                self.done(
                    from,
                    "shopWaitInput",
                    if called { StepOutcome::Called } else { StepOutcome::NotCalled },
                    Some("EVENTBUY"),
                    "Process.cs:2613-2623",
                )
            }
            ShopWaitDecision::NoMoney => {
                // Process.cs:2624-2625：删键入回显行 + 临时行提示；原版此支不置世代。
                self.host.delete_line(1);
                self.host.print_temporary_line(NOT_ENOUGH_MONEY_TEXT);
                self.back_to_shop_wait(from, "Process.cs:2624-2632")
            }
            ShopWaitDecision::OutOfStock => {
                self.host.delete_line(1);
                self.host.print_temporary_line(OUT_OF_STOCK_TEXT);
                self.back_to_shop_wait(from, "Process.cs:2629-2632")
            }
            ShopWaitDecision::UserShop => {
                // 越界/菜单编号：先把选择号写回内核 RESULT:0，USERSHOP 靠它分派（Process.cs:2634-2639）。
                self.calls.write_kernel_menu_result(input);
                let called = self.call_script("USERSHOP", true, false);
                self.state = SystemStateCode::ShopCallEventBuy;
                self.done(
                    from,
                    "shopWaitInput",
                    if called { StepOutcome::Called } else { StepOutcome::NotCalled },
                    Some("USERSHOP"),
                    "Process.cs:2634-2639",
                )
            }
        }
    }

    /// 商店购买失败分支收口（`BeginFlow.kt:2073-2076`）：只切回 Shop_WaitInput，重等由下一步取。
    pub(super) fn back_to_shop_wait(&mut self, from: SystemStateCode, evidence: &str) -> StateStep {
        self.state = SystemStateCode::ShopWaitInput;
        self.done(from, "shopWaitInput", StepOutcome::Continue, None, evidence)
    }

    /// `endCallEventBuy`（`BeginFlow.kt:2078-2105`）：末行是临时行 → 空行删 2 行画无效值、
    /// 置脏世代、回 Shop_CallShowShop；否则进 AutoSave_Skipped 走 endAutoSave。
    pub(super) fn step_shop_event_buy(&mut self) -> StateStep {
        if self.host.last_line_is_temporary() {
            if self.host.last_line_is_empty() {
                self.host.delete_line(2);
                self.host.print_temporary_line(INVALID_VALUE_TEXT);
            }
            self.host.mark_generation_updated();
            self.state = SystemStateCode::ShopCallShowShop;
            self.done(
                SystemStateCode::ShopCallEventBuy,
                "endCallEventBuy",
                StepOutcome::Continue,
                None,
                "Process.cs:2644-2653",
            )
        } else {
            self.state = SystemStateCode::AutoSaveSkipped;
            self.end_auto_save(
                SystemStateCode::ShopCallEventBuy,
                "endCallEventBuy",
                "Process.cs:2654-2657 / :2592-2601",
            )
        }
    }

    /// `endAutoSave`（`BeginFlow.kt:2111-2126`；C# `Process.cs:2592-2601`）：`isBegun` 由下次 step
    /// 开头的挂起 BEGIN 分支消费，故这里只「不切状态」；否则回 Shop_CallShowShop 跑 SHOW_SHOP。
    /// 开屏读档链（`Process.cs:2181-2190` Choice(1)→`beginLoadGameOpening` `:2699-2704`）不设
    /// begintype（`ProcessState.cs:38` isBegun=begintype!=NULL；`Begin(BeginType)` 内无参 Begin
    /// 末尾清 NULL `ProcessState.cs:270`），故开屏三态走完 endEventLoad 时 isBegun=false，走
    /// SHOW_SHOP 与 C# 一致；游戏内脚本 BEGIN 链的 pending 由 `begin_at_script_return` 重入。
    pub(super) fn end_auto_save(&mut self, from: SystemStateCode, handler: &str, evidence: &str) -> StateStep {
        if self.calls.is_begun() {
            return self.done(from, handler, StepOutcome::Continue, None, evidence);
        }
        self.state = SystemStateCode::ShopCallShowShop;
        let called = self.call_script("SHOW_SHOP", true, false);
        self.done(
            from,
            handler,
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("SHOW_SHOP"),
            evidence,
        )
    }

    // ---- 读档三态（BeginFlow.kt:2140-2184）------------------------------

    /// `beginDataLoaded`（`BeginFlow.kt:2140-2149`）：进 LoadData_CallSystemLoad 跑 SYSTEM_LOADEND。
    pub(super) fn step_data_loaded(&mut self) -> StateStep {
        let from = SystemStateCode::LoadDataDataLoaded;
        self.state = SystemStateCode::LoadDataCallSystemLoad;
        let called = self.call_script("SYSTEM_LOADEND", false, false);
        self.done(
            from,
            "beginDataLoaded",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("SYSTEM_LOADEND"),
            "Process.cs:2660-2667",
        )
    }

    /// `endSystemLoad`（`BeginFlow.kt:2158-2169`）：先卸两张临时载入图片名表，再跑 EVENTLOAD。
    pub(super) fn step_system_load(&mut self) -> StateStep {
        let from = SystemStateCode::LoadDataCallSystemLoad;
        self.host.unload_temp_loaded_const_image_names();
        self.host.unload_temp_loaded_graphics_image_names();
        self.state = SystemStateCode::LoadDataCallEventLoad;
        let called = self.call_script("EVENTLOAD", false, true);
        self.done(
            from,
            "endSystemLoad",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("EVENTLOAD"),
            "Process.cs:2669-2678",
        )
    }

    /// `endEventLoad`（`BeginFlow.kt:2178-2184`）：先发 onSaveLoaded 旁路通知，再走 endAutoSave。
    pub(super) fn step_event_load(&mut self) -> StateStep {
        self.host.on_save_loaded();
        self.end_auto_save(
            SystemStateCode::LoadDataCallEventLoad,
            "endEventLoad",
            "Process.cs:2680-2683 / :2592-2601",
        )
    }

    // ---- 存档/读档界面入口（BeginFlow.kt:2234-2263）----------------------

    /// `beginSaveGame` / `beginLoadGame`（`BeginFlow.kt:2234-2263`）：打印单行问句、
    /// 交宿主打印槽位列表，切到对应 WaitInput 并交还控制权（AWAIT_INPUT + HOST_INPUT）。
    /// 槽位选择四段 handler 需宿主 dataIsAvailable/page/saveTarget，本路不接管。
    pub(super) fn step_save_or_load_game_begin(&mut self, save: bool) -> StateStep {
        let from = if save {
            SystemStateCode::SaveGameBegin
        } else {
            SystemStateCode::LoadGameBegin
        };
        self.host
            .print_single_line(if save { SAVE_QUESTION_TEXT } else { LOAD_QUESTION_TEXT });
        self.host.print_save_data_slots(save);
        self.state = if save {
            SystemStateCode::SaveGameWaitInput
        } else {
            SystemStateCode::LoadGameWaitInput
        };
        self.await_host_input(
            from,
            if save { "beginSaveGame" } else { "beginLoadGame" },
            "存档/读档界面已显示，等待槽位选择输入（setWaitInput，Process.cs:2802）",
            if save {
                "Process.cs:2685-2690 / :2757-2815"
            } else {
                "Process.cs:2692-2697 / :2757-2815"
            },
        )
    }

    // ---- 阻塞步构造 helper ----------------------------------------------

    /// 宿主输入等待步（AWAIT_INPUT + HOST_INPUT）。
    pub(super) fn await_host_input(
        &self,
        from: SystemStateCode,
        handler: &str,
        message: &str,
        evidence: &str,
    ) -> StateStep {
        StateStep {
            from,
            handler: handler.to_string(),
            to: self.state,
            outcome: StepOutcome::AwaitInput,
            called_function: None,
            blocker: Some(FlowBlocker {
                kind: BlockerKind::HostInput,
                function: None,
                file: None,
                line: -1,
                pc: -1,
                message: message.to_string(),
                evidence: evidence.to_string(),
            }),
            evidence: evidence.to_string(),
        }
    }

    /// 宿主能力缺失阻塞步（BLOCKED + HOST_MISSING，不转态）。
    pub(super) fn blocked_host_missing(
        &self,
        from: SystemStateCode,
        handler: &str,
        message: &str,
        evidence: &str,
    ) -> StateStep {
        StateStep {
            from,
            handler: handler.to_string(),
            to: self.state,
            outcome: StepOutcome::Blocked,
            called_function: None,
            blocker: Some(FlowBlocker {
                kind: BlockerKind::HostMissing,
                function: None,
                file: None,
                line: -1,
                pc: -1,
                message: message.to_string(),
                evidence: evidence.to_string(),
            }),
            evidence: evidence.to_string(),
        }
    }
}
