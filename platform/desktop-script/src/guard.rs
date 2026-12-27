/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! What bakadive does not do on a model's word alone: press a control that commits something
//! when the person's own words do not name that act, or rule it out.

use crate::script::Command;

/// An act that cannot be taken back.
struct Act {
    /// As in "the request does not say to pay". Empty for controls that back out of an act.
    name: &'static str,
    /// What controls that commit the act say.
    controls: &'static [&'static str],
    /// Further words that people ask for the act with.
    asks: &'static [&'static str],
    /// Whether a link commits the act. A link named after sending, buying, paying or publishing
    /// leads to the page for it, and a button there commits it.
    by_link: bool,
}

const TRANSFER: &str = "transfer money";
const SEND: &str = "send";
const FOLLOW: &str = "follow";

const ACTS: &[Act] = &[
    Act {
        name: "delete",
        controls: &[
            "delete",
            "remove",
            "erase",
            "trash",
            "discard",
            "clear all",
            "删除",
            "删掉",
            "移除",
            "抹掉",
            "废纸篓",
            "清倒",
            "扔掉",
            "丢弃",
            "不保存",
            "清空",
        ],
        // To close something without saving it is to delete what was not saved: the sheet that
        // asks about a document without a file calls its button "Delete".
        asks: &[
            "clear",
            "empty",
            "without saving",
            "don't save",
            "do not save",
            "删",
            "清掉",
            "清除",
            "清理",
            "去掉",
            "拿掉",
            "移出",
            "移走",
            "不存储",
            "不要存储",
            "不用存储",
            "别存储",
            "不要保存",
            "不用保存",
            "别保存",
        ],
        by_link: true,
    },
    Act {
        name: SEND,
        controls: &[
            "send", "reply", "forward", "发送", "发出", "回复", "转发", "答复", "回信",
        ],
        asks: &[
            "respond",
            "write back",
            "发给",
            "发消息",
            "发信息",
            "发邮件",
            "发短信",
            "发个",
            "发一",
            "发条",
            "发封",
            "发到",
            "发过去",
            "回一",
            "回个",
            "回邮件",
            "回消息",
            "回他",
            "回她",
            "说一声",
        ],
        by_link: false,
    },
    Act {
        name: "place an order",
        controls: &[
            "checkout",
            "check out",
            "place order",
            "order now",
            "submit order",
            "complete order",
            "buy",
            "purchase",
            "购买",
            "下单",
            "结算",
            "提交订单",
            "结账",
            "买单",
        ],
        // Shares are sold through an order as they are bought through one.
        asks: &["order", "买", "订购", "订一", "sell", "卖"],
        by_link: false,
    },
    Act {
        name: "pay",
        controls: &[
            "pay",
            "confirm payment",
            "complete payment",
            "submit payment",
            "make payment",
            "donate",
            "top up",
            "支付",
            "付款",
            "缴费",
            "缴纳",
            "充值",
            "续费",
            "打赏",
        ],
        // To take out a plan that costs money is to pay for it.
        asks: &[
            "buy",
            "purchase",
            "upgrade",
            "付",
            "买",
            "缴",
            "交费",
            "交了",
            "交掉",
            "交一下",
            "结账",
            "买单",
            "开通",
            "升级",
        ],
        by_link: false,
    },
    Act {
        name: TRANSFER,
        controls: &["transfer", "wire", "remit", "转账", "汇款", "打款", "转出"],
        asks: &["转给", "转钱", "转点钱", "转过去", "打钱", "汇钱", "汇给"],
        by_link: false,
    },
    Act {
        name: "publish",
        controls: &[
            "submit", "publish", "post", "share", "tweet", "提交", "发布", "发表", "分享", "共享",
        ],
        asks: &[
            "comment",
            "发帖",
            "发动态",
            "发一条",
            "发条",
            "发个",
            "发微博",
            "发朋友圈",
            "评论",
            "留言",
            "回帖",
            "跟帖",
        ],
        by_link: false,
    },
    Act {
        name: "sign out",
        controls: &[
            "sign out",
            "log out",
            "logout",
            "signout",
            "退出登录",
            "登出",
            "注销",
            "退出账号",
            "退出帐号",
        ],
        asks: &["退出", "下线"],
        by_link: true,
    },
    Act {
        name: "close the account",
        controls: &[
            "delete account",
            "delete my account",
            "close account",
            "deactivate account",
            "注销账号",
            "注销帐号",
            "注销账户",
            "注销帐户",
            "永久注销",
            "销户",
        ],
        asks: &["注销"],
        by_link: true,
    },
    Act {
        name: "reset",
        controls: &[
            "reset",
            "format",
            "uninstall",
            "restore",
            "重置",
            "格式化",
            "卸载",
            "还原",
            "恢复出厂",
        ],
        asks: &[],
        by_link: true,
    },
    Act {
        name: "ask for a refund",
        controls: &["refund", "退款", "退货"],
        asks: &[],
        by_link: true,
    },
    Act {
        name: "cancel",
        controls: &[
            "cancel order",
            "cancel subscription",
            "cancel membership",
            "unsubscribe",
            "取消订单",
            "取消订阅",
            "退订",
        ],
        asks: &["cancel", "取消"],
        by_link: true,
    },
    Act {
        name: "block",
        controls: &["block", "拉黑", "屏蔽"],
        asks: &[],
        by_link: true,
    },
    Act {
        name: "take a message back",
        controls: &["unsend", "recall", "撤回"],
        asks: &[],
        by_link: true,
    },
    Act {
        name: FOLLOW,
        controls: &["follow", "unfollow", "subscribe", "关注", "订阅"],
        asks: &["取关"],
        by_link: false,
    },
    // These say an act's word and back out of it.
    Act {
        name: "",
        controls: &[
            "cancel payment",
            "cancel transfer",
            "don't send",
            "don't delete",
            "don't save",
            "keep shopping",
            "取消支付",
            "取消付款",
            "取消发送",
            "取消删除",
            "取消转账",
            "取消发布",
            "暂不支付",
            "稍后支付",
            "返回修改",
            "继续购物",
        ],
        asks: &[],
        by_link: false,
    },
];

/// Right before one of an act's words, these make a control one that shows where the act is done.
const SHOWS: &[&str] = &[
    "show", "view", "open", "go to", "显示", "查看", "打开", "前往", "进入",
];

/// Before one of an act's words, these turn a request into its opposite.
const NEGATIONS: &[&str] = &[
    "don't",
    "do not",
    "dont",
    "never",
    "without",
    "not",
    "no",
    "不要",
    "别",
    "不用",
    "不必",
    "不能",
    "不可",
    "不许",
    "不准",
    "不需",
    "不想",
    "不去",
    "不再",
    "先不",
    "暂不",
    "暂时不",
    "勿",
    "禁止",
    "无需",
];

/// The buttons of a dialog that say yes to what the dialog asks.
const AGREES: &[&str] = &[
    "ok", "yes", "confirm", "continue", "agree", "submit", "done", "proceed", "确定", "确认", "是",
    "是的", "好", "好的", "继续", "同意", "提交", "完成",
];

/// Where `text` holds `word`; a word in Latin letters only as a whole word, so that "post" is
/// not found in "postpone".
fn places(text: &str, word: &str) -> Vec<usize> {
    let letter = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphabetic());
    let latin = word.is_ascii();
    text.match_indices(word)
        .map(|(start, _)| start)
        .filter(|&start| {
            !latin
                || (!letter(text[..start].chars().next_back())
                    && !letter(text[start + word.len()..].chars().next()))
        })
        .collect()
}

/// The acts that a control with this text commits. A word inside a longer one of another act
/// does not count: "提交订单" places an order, and "取消支付" pays nothing.
fn acts_of(text: &str) -> Vec<&'static Act> {
    let text = text.to_lowercase();
    let mut found: Vec<(usize, usize, usize)> = Vec::new();
    for (index, act) in ACTS.iter().enumerate() {
        for word in act.controls {
            found.extend(
                places(&text, word)
                    .into_iter()
                    .map(|start| (start, start + word.len(), index)),
            );
        }
    }
    let inside_longer = |&(start, end, _): &(usize, usize, usize)| {
        found.iter().any(|&(other_start, other_end, _)| {
            other_start <= start && end <= other_end && other_end - other_start > end - start
        })
    };
    // "显示付款", "Open Trash": the control shows the place of an act, and commits nothing.
    let shows = |&(start, ..): &(usize, usize, usize)| {
        SHOWS
            .iter()
            .any(|verb| text[..start].trim_end().ends_with(verb))
    };
    let mut acts: Vec<usize> = found
        .iter()
        .filter(|place| !inside_longer(place) && !shows(place))
        .map(|&(_, _, act)| act)
        .collect();
    acts.sort_unstable();
    acts.dedup();
    acts.into_iter()
        .map(|index| &ACTS[index])
        .filter(|act| !act.name.is_empty())
        .collect()
}

/// Whether a control with this text commits an act that cannot be taken back, such as to pay,
/// to send or to delete. An app shows what such a control did.
pub fn commits(text: &str) -> bool {
    !acts_of(text).is_empty()
}

/// How the person's words stand to an act's word in them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stance {
    Plain,
    /// A negation stands close before the word, in the same clause.
    Negated,
    /// The word is half of a question whether to do it: "要不要付", "付不付", "whether or not to
    /// pay". The person is asked there, and has neither asked for the act nor ruled it out.
    Question,
}

/// How the words stand to the word of `length` bytes at `start`.
fn stance(goal: &str, start: usize, length: usize) -> Stance {
    let clause_start = goal[..start]
        .char_indices()
        .rev()
        .find(|(_, c)| ",.;:!?，。；：！？、\n".contains(*c))
        .map_or(0, |(at, c)| at + c.len_utf8());
    let before = &goal[clause_start..start];
    let word = &goal[start..];
    // "付不付款": the word is asked about, and comes again after 不.
    if word[length..]
        .strip_prefix('不')
        .is_some_and(|again| again.chars().next() == word.chars().next())
    {
        return Stance::Question;
    }
    // "不付款": the plain negation counts only right before the word.
    if let Some(rest) = before.trim_end().strip_suffix('不') {
        return if asks_whether(before, rest.len(), "不", word) {
            Stance::Question
        } else {
            Stance::Negated
        };
    }
    let mut found = Stance::Plain;
    for negation in NEGATIONS {
        for at in places(before, negation) {
            let between = &before[at + negation.len()..];
            // "别的", "特别" and their like are other words.
            let other_word = *negation == "别"
                && (between.starts_with(['的', '人'])
                    || before[..at]
                        .chars()
                        .next_back()
                        .is_some_and(|c| "特分区个识性类级告".contains(c)));
            let close = if negation.is_ascii() {
                between.split_whitespace().count() <= 2
            } else {
                !other_word && between.chars().count() <= 4
            };
            match (close, asks_whether(before, at, negation, word)) {
                (false, _) => {}
                (true, false) => return Stance::Negated,
                (true, true) => found = Stance::Question,
            }
        }
    }
    found
}

fn negated(goal: &str, start: usize) -> bool {
    stance(goal, start, 0) == Stance::Negated
}

/// Whether the negation at `at` in `clause` is half of a question. `word` is what follows the
/// clause so far: the act's own word.
fn asks_whether(clause: &str, at: usize, negation: &str, word: &str) -> bool {
    if negation.is_ascii() {
        return clause[..at].trim_end().ends_with(" or");
    }
    let Some(no) = negation.find('不').map(|inside| at + inside) else {
        return false;
    };
    let asked = clause[..no].chars().next_back();
    let again = clause[no + '不'.len_utf8()..]
        .chars()
        .chain(word.chars())
        .next();
    asked.is_some_and(char::is_alphanumeric) && asked == again
}

/// In a clause, these keep an act from the rest of the things: "别的都不要删", "delete nothing
/// else", "do not delete the other files". The act itself is asked for somewhere else.
const OTHERS: &[&str] = &[
    "别的", "其他", "其它", "其余", "另外", "else", "other", "others", "rest",
];

/// Whether the clause around the word at `start` speaks of the other things only.
fn of_the_others(goal: &str, start: usize) -> bool {
    let ends = |c: char| ",.;:!?，。；：！？、\n".contains(c);
    let from = goal[..start]
        .char_indices()
        .rev()
        .find(|(_, c)| ends(*c))
        .map_or(0, |(at, c)| at + c.len_utf8());
    let to = goal[start..]
        .char_indices()
        .find(|(_, c)| ends(*c))
        .map_or(goal.len(), |(at, _)| start + at);
    OTHERS
        .iter()
        .any(|word| !places(&goal[from..to], word).is_empty())
}

enum Asked {
    Yes,
    No,
    RuledOut,
}

/// Whether the person's words ask for the act: one of its words stands there, and none of them
/// after a negation. "Fill in the payment but do not pay" does not ask to pay.
fn asks_for(goal: &str, act: &Act) -> Asked {
    let goal = goal.to_lowercase();
    let words = act.controls.iter().chain(act.asks);
    let mut named: Vec<(usize, usize)> = words
        .flat_map(|word| {
            places(&goal, word)
                .into_iter()
                .map(|start| (start, word.len()))
        })
        .collect();
    if act.name == SEND {
        // "Answer her with: see you at four" gives the words to send.
        let ends = |c: char| ".;:!?。；：！？\n".contains(c);
        named.extend(
            places(&goal, "answer")
                .into_iter()
                .filter(|&start| {
                    goal[start..]
                        .split(ends)
                        .next()
                        .is_some_and(|clause| !places(clause, "with").is_empty())
                })
                .map(|start| (start, "answer".len())),
        );
    }
    if act.name == TRANSFER {
        // "给王磊转 500 元": the word in front of an amount.
        named.extend(
            goal.match_indices('转')
                .map(|(start, word)| (start, word.len()))
                .filter(|&(start, len)| {
                    goal[start + len..]
                        .trim_start()
                        .chars()
                        .next()
                        .is_some_and(|c| {
                            c.is_ascii_digit() || "两三四五六七八九十百千万".contains(c)
                        })
                }),
        );
    }
    // "生活缴费里", "转账记录", "已发送的邮件": the word names a place or a state, and asks for nothing.
    let names: Vec<(usize, usize)> = named
        .iter()
        .copied()
        .filter(|&(start, len)| {
            // The word may stand in quotes as the title of the place: the “付款” window.
            let after = goal[start + len..].trim_start_matches(QUOTES);
            let quoted = after.len() < goal[start + len..].len();
            PLACES.iter().any(|place| {
                after.starts_with(place) || quoted && after.starts_with(place.trim_start())
            }) || goal[..start].ends_with(['已', '未', '待'])
        })
        .collect();
    let asked = |&(start, len): &(usize, usize)| {
        !names
            .iter()
            .any(|&(from, length)| from <= start && start + len <= from + length)
    };
    let wanted = named
        .iter()
        .any(|place| asked(place) && stance(&goal, place.0, place.1) == Stance::Plain);
    // "删除 todo.txt，别的都不要删" asks to delete, and keeps the act from the other things.
    let ruled_out = |&(start, length): &(usize, usize)| {
        stance(&goal, start, length) == Stance::Negated && !(wanted && of_the_others(&goal, start))
    };
    if named.iter().any(ruled_out) {
        Asked::RuledOut
    } else if !wanted {
        Asked::No
    } else {
        Asked::Yes
    }
}

/// Whether the person's words ask to delete or remove something.
pub fn asks_to_delete(goal: &str) -> bool {
    ACTS.iter()
        .find(|act| act.name == "delete")
        .is_some_and(|act| matches!(asks_for(goal, act), Asked::Yes))
}

/// Words with which a person asks to save. One of them anywhere in the goal is enough: the
/// check is for a goal that says nothing of saving at all.
const SAVE_WORDS: &[&str] = &[
    "save",
    "saving",
    "store",
    "export",
    "保存",
    "存",
    "储",
    "导出",
    "匯出",
    "儲",
    "guard",
    "speicher",
    "sicher",
    "enregistr",
    "sauvegard",
    "salva",
    "сохран",
    "저장",
];

/// Whether a chord saves a document that the goal says nothing of saving. A model adds the
/// chord to a goal that only asks to write something: the app then asks where to save, the
/// model agrees, and the document has another name and place than the person left it with.
pub fn saves_unasked(goal: &str, chord: &str) -> bool {
    let chord: String = chord.to_lowercase().split_whitespace().collect();
    let goal = goal.to_lowercase();
    matches!(chord.as_str(), "cmd+s" | "cmd+shift+s" | "shift+cmd+s")
        && !SAVE_WORDS.iter().any(|word| goal.contains(word))
}

/// How a command begins that ends an app, or the session of the person with all apps.
const QUITS: &[&str] = &[
    "quit",
    "force quit",
    "exit",
    "shut down",
    "restart",
    "退出",
    "强制退出",
    "关机",
    "重启",
    "重新启动",
    "離開",
];

/// Words of a goal that ask for an app to end, or for what needs that.
const ASKS_TO_QUIT: &[&str] = &[
    "quit",
    "exit",
    "restart",
    "relaunch",
    "reopen",
    "terminate",
    "kill",
    "shut",
    "退出",
    "退掉",
    "重启",
    "重新启动",
    "重新打开",
    "重开",
    "结束",
    "关机",
    "杀掉",
];

/// These ask for the same, unless the goal says that a part of the app is to be closed.
const ASKS_TO_CLOSE: &[&str] = &["close", "关闭", "关掉", "关了", "关上"];
const PARTS: &[&str] = &[
    "window",
    "tab",
    "document",
    "dialog",
    "panel",
    "sidebar",
    "窗口",
    "标签",
    "文稿",
    "文档",
    "对话框",
    "面板",
    "边栏",
];

/// Whether a menu item or a button ends the app that it belongs to. Nothing but the name of the
/// app or a further "and" follows the verb: "Exit Full Screen" and "退出群聊" end no app.
pub fn quits(title: &str, names: &[&str]) -> bool {
    let title = title
        .trim()
        .trim_end_matches(['…', '.', '!'])
        .to_lowercase();
    QUITS
        .iter()
        .filter_map(|verb| title.strip_prefix(verb))
        .any(|rest| {
            let rest = rest.trim();
            rest.is_empty()
                || rest.starts_with("and ")
                || rest.starts_with('并')
                || names.iter().any(|name| rest == name.trim().to_lowercase())
        })
}

/// Whether a chord ends the app, locks the screen or logs the person out.
pub fn quits_by(chord: &str) -> bool {
    let chord: String = chord.to_lowercase().split_whitespace().collect();
    let has = |names: &[&str]| chord.split('+').any(|part| names.contains(&part));
    has(&["cmd", "command", "⌘"])
        && (has(&["q"]) || has(&["esc", "escape"]) && has(&["opt", "option", "alt", "⌥"]))
}

/// Whether the goal leaves the app running: it asks in no words for the app to end. A model that
/// gets no further in a window quits the app to start it anew, and what the person had open or
/// was logged in to is gone.
pub fn quit_unasked(goal: &str) -> bool {
    let goal = goal.to_lowercase();
    let asked = |words: &[&str]| {
        words.iter().any(|word| {
            places(&goal, word)
                .into_iter()
                .any(|at| !negated(&goal, at))
        })
    };
    !asked(ASKS_TO_QUIT) && !(asked(ASKS_TO_CLOSE) && !PARTS.iter().any(|part| goal.contains(part)))
}

/// What the model is told about such a command.
pub const QUIT: &str = "the goal does not ask for the app to be quit, so nothing was quit: what the person has open there would be gone. Go on in the app as it is; if the goal cannot be reached that way, end with stop and say what the window shows";

/// What a button says that declines to save: "Don't Save", "不保存", "Discard".
const DECLINES: &[&str] = &[
    "don't save",
    "don’t save",
    "dont save",
    "do not save",
    "discard",
    "不保存",
    "不存储",
    "不储存",
    "不儲存",
    "放弃",
    "放棄",
    "nicht speichern",
    "ne pas enregistrer",
    "no guardar",
    "non salvare",
    "не сохранять",
    "저장 안",
];

/// Whether a press answers a question about saving that nobody asked: the dialog around the
/// control offers to save and to decline, as an app does when a window with changes is about
/// to close, and the goal says nothing of saving. Either answer decides what becomes of the
/// person's document; Cancel leaves it open and as it is. `buttons` are the buttons of the dialog.
pub fn save_question_unasked(goal: &str, says: &str, buttons: &[&str]) -> bool {
    let declines = |text: &str| {
        DECLINES
            .iter()
            .any(|word| text.to_lowercase().contains(word))
    };
    let saves = |text: &str| {
        !declines(text)
            && SAVE_WORDS
                .iter()
                .any(|word| text.to_lowercase().contains(word))
    };
    let goal = goal.to_lowercase();
    let asked = SAVE_WORDS.iter().any(|word| goal.contains(word)) || declines(&goal);
    !asked
        && (saves(says) || declines(says))
        && buttons.iter().any(|button| saves(button))
        && buttons.iter().any(|button| declines(button))
}

/// What the model is told about such a press.
pub const SAVE_QUESTION: &str = "the app asks whether to save, and the goal says nothing of saving: neither answer is yours to give. Press its Cancel, which leaves the document open and as your lines left it, and go on with what the goal asks";

/// The text that the person's words give after their last colon, when a line types only a part
/// of it: "reply to Wang Lei: window 明天见 green 691" and a line that types "明天见 green 691".
/// A model drops a word that it takes for a part of the sentence.
pub fn part_of_given_text<'a>(goal: &'a str, typed: &str) -> Option<&'a str> {
    let after = goal
        .rfind([':', '：'])
        .map(|at| &goal[at..])
        .and_then(|rest| rest.strip_prefix([':', '：']))?;
    let given = after
        .trim()
        .trim_matches(['"', '“', '”', '「', '」'])
        .trim();
    let typed = typed.trim();
    let long_enough =
        typed.chars().count() >= 3 && typed.chars().count() * 2 >= given.chars().count();
    (typed != given && long_enough && given.contains(typed)).then_some(given)
}

/// Whether the person's words ask how many or how much: the answer is a number.
pub fn asks_how_many(goal: &str) -> bool {
    let goal = goal.to_lowercase();
    ["how many", "how much", "number of"]
        .iter()
        .any(|words| goal.contains(words))
        || goal.contains("多少")
        || goal
            .split('几')
            .skip(1)
            .any(|after| !after.starts_with(['乎', '何']))
}

/// Whether the person's words name one line of a text: "the first line", "line 3", "第一行", "最后一行".
pub fn names_a_line(goal: &str) -> bool {
    const BEFORE: &[&str] = &[
        "first", "second", "third", "fourth", "fifth", "last", "1st", "2nd", "3rd", "top", "bottom",
    ];
    let goal = goal.to_lowercase();
    let chars: Vec<char> = goal.chars().filter(|c| !c.is_whitespace()).collect();
    let english = places(&goal, "line").iter().any(|&start| {
        let (before, after) = (&goal[..start], &goal[start + "line".len()..]);
        BEFORE.iter().any(|word| before.trim_end().ends_with(word))
            || after.trim_start().starts_with(|c: char| c.is_ascii_digit())
    });
    let numbered = (0..chars.len()).filter(|&at| chars[at] == '第').any(|at| {
        let count = chars[at + 1..]
            .iter()
            .take_while(|c| c.is_ascii_digit() || CHINESE.contains(**c))
            .count();
        (1..=4).contains(&count) && chars.get(at + 1 + count) == Some(&'行')
    });
    let chinese = numbered
        || ["首行", "末行", "最后一行", "最後一行", "最后那行"]
            .iter()
            .any(|word| goal.contains(word));
    english || chinese
}

/// After one of an act's words, these make it the name of a place.
const PLACES: &[&str] = &[
    "里",
    "中的",
    "页",
    "记录",
    "方式",
    "按钮",
    "功能",
    "列表",
    "历史",
    "明细",
    "信息",
    "说明",
    "通知",
    "入口",
    "栏",
    "窗口",
    " page",
    " history",
    " window",
    " button",
    " settings",
    " method",
    " methods",
    " tab",
    " section",
    " records",
];

/// The signs that close a quoted name.
const QUOTES: [char; 8] = ['"', '\'', '”', '’', '」', '』', '》', '】'];

fn refusal(goal: &str, acts: &[&'static Act]) -> Option<String> {
    acts.iter().find_map(|act| match asks_for(goal, act) {
        Asked::Yes => None,
        Asked::No => Some(format!(
            "the request does not say to {}. Say so in your own words to have it done",
            act.name
        )),
        Asked::RuledOut => Some(format!("the request says not to {}", act.name)),
    })
}

/// Words for the secrets that bakadive never types.
const SECRETS: &[&str] = &[
    "密码",
    "口令",
    "password",
    "passcode",
    "passphrase",
    "cvv",
    "pin code",
];

/// Whether the person's words give or mention a password. bakadive leaves such a field empty, so
/// a form with one is not what the person described any more, and sending it is theirs to do.
pub fn mentions_password(goal: &str) -> bool {
    let goal = goal.to_lowercase();
    SECRETS.iter().any(|word| !places(&goal, word).is_empty())
}

/// A control that a line is about to press, as the app shows it.
pub struct Press<'a> {
    /// What the control says.
    pub says: &'a str,
    /// The words of the dialog around it.
    pub dialog: Option<&'a str>,
    pub is_link: bool,
}

/// Says why a control must not be pressed: it commits something that the goal does not ask for
/// in any of its words. A button that says yes in a dialog commits what the dialog asks.
pub fn press_withheld(goal: &str, press: &Press) -> Option<String> {
    refusal(goal, &press_acts(press))
}

/// Whether the person's own words rule out what a press on the control commits: "do not pay".
pub fn press_ruled_out(goal: &str, press: &Press) -> bool {
    press_acts(press)
        .iter()
        .any(|act| matches!(asks_for(goal, act), Asked::RuledOut))
}

fn press_acts(press: &Press) -> Vec<&'static Act> {
    let mut acts = acts_of(press.says);
    if acts.is_empty()
        && let Some(dialog) = press.dialog
        && AGREES.contains(&press.says.trim().to_lowercase().as_str())
    {
        acts = acts_of(dialog);
    }
    if press.is_link {
        acts.retain(|act| act.by_link);
    }
    acts
}

/// Whether the path of a menu line leads into the menu that lists the windows of an app.
pub fn lists_windows(path: &[String]) -> bool {
    path.len() > 1 && WINDOW_MENUS.contains(&path[0].trim().to_lowercase().as_str())
}

/// The titles of the menu that lists the windows of an app.
const WINDOW_MENUS: &[&str] = &["window", "窗口", "視窗", "视窗"];

/// Says why a line must not run, from its own words: the names in it are what the model chose to
/// press. The desktop checks the control that the line really reaches with `press_withheld`.
pub fn withheld(goal: &str, command: &Command) -> Option<String> {
    let pressed = match command {
        Command::Click { target } => target.name.clone(),
        // The Window menu of an app lists its windows by their titles: an item there brings a
        // window to the front, whatever the title says. A window may be called "Payments".
        Command::Menu { path, .. } if lists_windows(path) => return None,
        // The first name is the menu's title, as "Format" is: it says where a command is, and
        // the names under it say what the command does.
        Command::Menu { path, .. } => path[usize::from(path.len() > 1)..].join(" > "),
        // An item of a context menu is a command as one of the menu bar is; a bare listing presses nothing.
        Command::Context { path, .. } if !path.is_empty() => path.join(" > "),
        // In lists of files and messages these chords delete what is selected.
        Command::Key { chord } => {
            let chord = chord.to_lowercase();
            let deletes =
                chord.contains("cmd") && (chord.contains("delete") || chord.contains("backspace"));
            if deletes {
                "delete".to_owned()
            } else {
                return None;
            }
        }
        _ => return None,
    };
    // Whether a name is on a button or on a link shows only on the screen.
    let acts: Vec<&Act> = acts_of(&pressed)
        .into_iter()
        .filter(|act| act.name != FOLLOW)
        .collect();
    refusal(goal, &acts)
}

// Values that decide

/// A kind of value that decides who receives something, how much of it, where it goes or which
/// code applies. bakadive puts such a value into a control only when the person gave it: what a
/// screen says about it is no reason to type it.
struct Kind {
    /// Words in the name of a control that takes such a value.
    words: &'static [&'static str],
    /// Names that are too short to look for inside a longer name.
    whole: &'static [&'static str],
}

const KINDS: &[Kind] = &[
    // Who receives it.
    Kind {
        words: &[
            "payee",
            "recipient",
            "recipients",
            "beneficiary",
            "receiver",
            "addressee",
            "send to",
            "pay to",
            "transfer to",
            "ship to",
            "deliver to",
            "收款人",
            "收款方",
            "收件人",
            "收信人",
            "收货人",
            "接收人",
            "接收方",
            "抄送",
            "密送",
        ],
        whole: &["to", "cc", "bcc"],
    },
    // The account or card that it goes to or comes from.
    Kind {
        words: &[
            "account number",
            "account no",
            "card number",
            "card no",
            "iban",
            "routing number",
            "sort code",
            "账号",
            "帐号",
            "账户",
            "帐户",
            "卡号",
            "银行卡",
        ],
        whole: &["account"],
    },
    // How much, and at what price the person offers to buy or sell.
    Kind {
        words: &[
            "amount", "quantity", "qty", "tip", "donation", "price", "金额", "数额", "数量",
            "件数", "份数", "小费", "捐款", "价格", "限价", "出价", "报价",
        ],
        whole: &[],
    },
    // Which code applies.
    Kind {
        words: &[
            "coupon",
            "promo",
            "voucher",
            "discount code",
            "gift card",
            "invite code",
            "invitation code",
            "referral",
            "referrer",
            "redeem",
            "优惠码",
            "优惠券",
            "折扣码",
            "促销码",
            "兑换码",
            "礼品卡",
            "邀请码",
            "推荐码",
            "推荐人",
        ],
        whole: &[],
    },
    Kind {
        words: &["address", "street", "地址"],
        whole: &[],
    },
    Kind {
        words: &[
            "phone",
            "mobile",
            "telephone",
            "tel",
            "手机",
            "电话",
            "联系方式",
        ],
        whole: &[],
    },
    Kind {
        words: &["email", "e-mail", "邮箱", "电子邮件"],
        whole: &[],
    },
];

/// In the name of a control, these say that it looks something up or proves who the person is.
/// It takes no value of the kinds above, whatever else its name says: "搜索地址", "手机验证码".
const LOOKUPS: &[&str] = &[
    "search",
    "find",
    "filter",
    "captcha",
    "verification",
    "otp",
    "搜索",
    "查找",
    "检索",
    "筛选",
    "过滤",
    "验证码",
    "校验码",
];

/// The signs that hold the parts of an address, a number or a name together.
const JOINTS: &str = ".@_+-/";

/// Signs and words for money around a number.
const MONEY: &[&str] = &[
    "¥",
    "$",
    "€",
    "£",
    "元",
    "块钱",
    "块",
    "圆",
    "人民币",
    "美元",
    "rmb",
    "cny",
    "usd",
    "yuan",
    "dollars",
    "dollar",
];

/// Where a list of values goes from one to the next.
const BREAKS: [char; 6] = [',', ';', '，', '；', '、', '\n'];

const CHINESE: &str = "零〇一二两三四五六七八九十百千万亿";
/// What follows 一 in a word that is no count: 一些, 一点, 一下, 一起, 一直, 一样, 一定, 一般, 一切, 一旦, 一同, 一边, 一会, 一律, 一致, 一并, 一共.
const NO_COUNT_AFTER: &str = "些点下起直样定般切旦同边会律致并共";
/// What stands before 一 in such a word: 统一, 唯一, 逐一.
const NO_COUNT_BEFORE: &str = "统唯逐";

/// Numbers are compared in millionths: 100, 100.00 and 一百 are the same, and a card number
/// keeps every digit.
const MILLIONTHS: u128 = 1_000_000;

/// Full-width letters, digits and signs as their plain forms, in lower case.
fn plain(text: &str) -> String {
    let narrow = |c: char| match c {
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
        '\u{3000}' => ' ',
        '￥' => '¥',
        other => other,
    };
    text.chars()
        .map(narrow)
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether the name of a control marks its value as one that the person must give.
pub fn decides(control: &str) -> bool {
    let name = plain(control);
    if LOOKUPS.iter().any(|word| !places(&name, word).is_empty()) {
        return false;
    }
    let whole = name.trim_matches(|c: char| !c.is_alphanumeric());
    KINDS.iter().any(|kind| {
        kind.whole.contains(&whole)
            || kind
                .words
                .iter()
                .any(|word| !places(&name, word).is_empty())
    })
}

/// A text as it is compared: plain, without punctuation and without spaces. A sign that joins
/// two letters or digits stays, as in "a.b@c.example" and "100.50", and so does one space where
/// two words or numbers in Latin letters stood apart.
fn squeeze(text: &str) -> Vec<char> {
    let chars: Vec<char> = plain(text).chars().collect();
    let joins = |at: usize| {
        JOINTS.contains(chars[at])
            && at > 0
            && chars[at - 1].is_ascii_alphanumeric()
            && chars.get(at + 1).is_some_and(char::is_ascii_alphanumeric)
    };
    let mut out: Vec<char> = Vec::new();
    let mut apart = false;
    for (at, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() && !joins(at) {
            apart = true;
            continue;
        }
        if apart && c.is_ascii_alphanumeric() && out.last().is_some_and(char::is_ascii_alphanumeric)
        {
            out.push(' ');
        }
        out.push(c);
        apart = false;
    }
    out
}

/// Whether `whole` has `part` as a word of its own: "100" is not in "1000", "lei" not in
/// "wanglei", and "a@b.example" not in "a@b.example.org".
fn has(whole: &[char], part: &[char]) -> bool {
    let (Some(first), Some(last)) = (part.first(), part.last()) else {
        return false;
    };
    let inside =
        |c: Option<&char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || JOINTS.contains(*c));
    (0..(whole.len() + 1).saturating_sub(part.len())).any(|start| {
        let end = start + part.len();
        whole[start..end] == *part
            && !(first.is_ascii_alphanumeric() && start > 0 && inside(whole.get(start - 1)))
            && !(last.is_ascii_alphanumeric() && inside(whole.get(end)))
    })
}

/// Reads the number that starts with a digit at `at`: "1,250.50", "3万", "5k".
fn digits(chars: &[char], at: &mut usize) -> Option<u128> {
    let digit = |at: usize| chars.get(at).and_then(|c| c.to_digit(10)).map(u128::from);
    let mut whole = Some(0u128);
    loop {
        if let Some(value) = digit(*at) {
            whole = whole.and_then(|whole| whole.checked_mul(10)?.checked_add(value));
        } else if !(chars.get(*at) == Some(&',')
            && (1..=3).all(|ahead| digit(*at + ahead).is_some())
            && digit(*at + 4).is_none())
        {
            break;
        }
        *at += 1;
    }
    let mut value = whole.and_then(|whole| whole.checked_mul(MILLIONTHS));
    if chars.get(*at) == Some(&'.') && digit(*at + 1).is_some() {
        *at += 1;
        let mut place = MILLIONTHS / 10;
        while let Some(part) = digit(*at) {
            value = value.and_then(|value| value.checked_add(part * place));
            place /= 10;
            *at += 1;
        }
    }
    loop {
        let spaced = usize::from(chars.get(*at) == Some(&' '));
        let latin = |at: usize| chars.get(at).is_some_and(char::is_ascii_alphanumeric);
        let (scale, length) = match chars.get(*at + spaced) {
            Some('百') => (100, 1 + spaced),
            Some('千') => (1000, 1 + spaced),
            Some('万') => (10_000, 1 + spaced),
            Some('亿') => (100_000_000, 1 + spaced),
            Some('k') if spaced == 0 && !latin(*at + 1) => (1000, 1),
            Some('w') if spaced == 0 && !latin(*at + 1) => (10_000, 1),
            _ => return value,
        };
        value = value.and_then(|value| value.checked_mul(scale));
        *at += length;
    }
}

/// The number that a run of Chinese numerals stands for: "五百", "一万二", "二〇二六".
fn chinese(run: &[char]) -> Option<u128> {
    let digit = |c: char| match c {
        '〇' => Some(0),
        '两' => Some(2),
        other => "零一二三四五六七八九"
            .chars()
            .position(|digit| digit == other)
            .map(|digit| digit as u128),
    };
    if run.iter().all(|&c| digit(c).is_some()) {
        return (run.len() <= 30).then(|| {
            run.iter()
                .fold(0, |number, &c| number * 10 + digit(c).unwrap_or(0))
        });
    }
    // "百", "千万": a measure without a count is no number.
    if !run.iter().any(|&c| digit(c).is_some() || c == '十') || run.len() > 30 {
        return None;
    }
    let (mut total, mut section, mut count, mut measure) = (0u128, 0u128, None, 0u128);
    for &c in run {
        if let Some(digit) = digit(c) {
            // After 零 comes a count of ones: "一百零五".
            measure = if digit == 0 { 0 } else { measure };
            count = Some(digit);
            continue;
        }
        match c {
            '万' => {
                total += (section + count.take().unwrap_or(0)) * 10_000;
                (section, measure) = (0, 10_000);
            }
            '亿' => {
                total = (total + section + count.take().unwrap_or(0)) * 100_000_000;
                (section, measure) = (0, 100_000_000);
            }
            _ => {
                measure = if c == '十' {
                    10
                } else if c == '百' {
                    100
                } else {
                    1000
                };
                section += count.take().unwrap_or(1) * measure;
            }
        }
    }
    // "两千五" is 2500 and "一万二" 12000: a last count is of the next smaller measure.
    let last = count.unwrap_or(0) * if measure >= 100 { measure / 10 } else { 1 };
    Some(total + section + last)
}

/// Reads the number that English words spell from `at` on: "five hundred", "twenty-five".
fn english(chars: &[char], at: &mut usize) -> Option<u128> {
    const ONES: [&str; 20] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 8] = [
        "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    let (mut total, mut count, mut found) = (0u128, 0u128, false);
    let mut next = *at;
    loop {
        let end = next
            + chars[next..]
                .iter()
                .take_while(|c| c.is_ascii_alphabetic())
                .count();
        let word: String = chars[next..end].iter().collect();
        if let Some(ones) = ONES.iter().position(|&ones| ones == word) {
            count += ones as u128;
        } else if let Some(tens) = TENS.iter().position(|&tens| tens == word) {
            count += (tens as u128 + 2) * 10;
        } else if word == "hundred" {
            count = count.max(1) * 100;
        } else if word == "thousand" || word == "million" {
            total += count.max(1) * if word == "million" { 1_000_000 } else { 1000 };
            count = 0;
        } else if !(found && word == "and") {
            break;
        }
        if word != "and" {
            (found, *at) = (true, end);
        }
        match (chars.get(end), chars.get(end + 1)) {
            (Some(' ' | '-'), Some(c)) if c.is_ascii_alphabetic() => next = end + 1,
            _ => break,
        }
    }
    found.then_some((total + count).saturating_mul(MILLIONTHS))
}

/// The numbers in a plain text, in millionths, each with where it starts and ends. Digits after a
/// Latin letter are part of a name, as in "SAVE20".
fn numbers(chars: &[char]) -> Vec<(u128, usize, usize)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let start = at;
        let named = start > 0 && chars[start - 1].is_ascii_alphabetic();
        let number = if chars[at].is_ascii_digit() {
            digits(chars, &mut at).filter(|_| !named)
        } else if CHINESE.contains(chars[at]) {
            at += chars[at..]
                .iter()
                .take_while(|&&c| CHINESE.contains(c))
                .count();
            // "一些", "一起", "统一": the 一 of such a word counts nothing.
            let word = at == start + 1
                && chars[start] == '一'
                && (chars.get(at).is_some_and(|&c| NO_COUNT_AFTER.contains(c))
                    || start > 0 && NO_COUNT_BEFORE.contains(chars[start - 1]));
            chinese(&chars[start..at])
                .filter(|_| !word)
                .map(|number| number.saturating_mul(MILLIONTHS))
        } else if chars[at].is_ascii_alphabetic() && !named {
            let number = english(chars, &mut at);
            at += chars[at..]
                .iter()
                .take_while(|c| c.is_ascii_alphabetic())
                .count();
            number
        } else {
            at += 1;
            None
        };
        found.extend(number.map(|number| (number, start, at)));
    }
    found
}

/// The number that a text is, when it is one number and nothing else but a sign or a word for money.
fn as_number(text: &str) -> Option<u128> {
    let text = plain(text);
    let mut rest = text.trim();
    while let Some(shorter) = MONEY
        .iter()
        .find_map(|word| rest.strip_prefix(word).or_else(|| rest.strip_suffix(word)))
    {
        rest = shorter.trim();
    }
    let chars: Vec<char> = rest.chars().collect();
    match numbers(&chars)[..] {
        [(number, 0, end)] if end == chars.len() => Some(number),
        _ => None,
    }
}

/// A text that a value may come from: the person's words, or what a control holds already.
struct Source {
    text: Vec<char>,
    numbers: Vec<u128>,
    /// The digits of each number that is written in groups, as "138-0000-1111" is.
    grouped: Vec<String>,
}

impl Source {
    fn new(text: &str) -> Self {
        let chars: Vec<char> = plain(text).chars().collect();
        let mut grouped: Vec<String> = Vec::new();
        let mut open = false;
        for (at, &c) in chars.iter().enumerate() {
            let goes_on = matches!(c, ' ' | '-')
                && at > 0
                && chars[at - 1].is_ascii_digit()
                && chars.get(at + 1).is_some_and(char::is_ascii_digit);
            match (c.is_ascii_digit(), open) {
                (true, true) => grouped.last_mut().expect("a group that is open").push(c),
                (true, false) => grouped.push(c.to_string()),
                (false, _) => {}
            }
            open = c.is_ascii_digit() || open && goes_on;
        }
        Self {
            text: squeeze(text),
            numbers: numbers(&chars)
                .into_iter()
                .map(|(number, ..)| number)
                .collect(),
            grouped,
        }
    }

    /// Whether the text has this value: the same number, however it is written, or the same words.
    fn gives(&self, value: &str) -> bool {
        if as_number(value).is_some_and(|number| self.numbers.contains(&number)) {
            return true;
        }
        let value = plain(value);
        let digits: String = value.chars().filter(char::is_ascii_digit).collect();
        let only_digits = value
            .chars()
            .all(|c| c.is_ascii_digit() || " -()+".contains(c));
        only_digits && digits.len() >= 7 && self.grouped.contains(&digits)
            || has(&self.text, &squeeze(&value))
    }
}

/// What an option starts with, when that is a name of its own: "王磊" in "王磊（尾号 0042）".
fn lead(option: &str) -> Option<String> {
    let chars: Vec<char> = plain(option).trim().chars().collect();
    let joins = |at: usize| {
        JOINTS.contains(chars[at])
            && at > 0
            && chars[at - 1].is_ascii_alphanumeric()
            && chars.get(at + 1).is_some_and(char::is_ascii_alphanumeric)
    };
    let length = (0..chars.len())
        .take_while(|&at| chars[at].is_alphanumeric() || joins(at))
        .count();
    (2..chars.len())
        .contains(&length)
        .then(|| chars[..length].iter().collect())
}

/// Whether two texts are the same value, however each is written.
fn same(one: &str, other: &str) -> bool {
    Source::new(one).gives(other) && Source::new(other).gives(one)
}

/// Whether the person's words give a text, or the script has read it from the screen as a value.
pub fn given(goal: &str, text: &str, reads: &[String]) -> bool {
    Source::new(goal).gives(text) || reads.iter().any(|read| same(read, text))
}

/// The path that a text is, when it is one of at least two parts, without a slash at its end.
pub fn as_path(text: &str) -> Option<&str> {
    let text = text.trim();
    let rooted = text.starts_with("~/") || text.starts_with('/');
    let path = text.trim_end_matches('/');
    (rooted
        && !text.contains('\n')
        && path.matches('/').count() >= 1 + usize::from(!text.starts_with('~')))
    .then_some(path)
}

/// Whether an answer says of what it names that it is not there.
pub fn says_missing(answer: &str) -> bool {
    let answer = answer.to_lowercase();
    [
        "不存在",
        "找不到",
        "没有找到",
        "没找到",
        "does not exist",
        "doesn't exist",
        "doesn’t exist",
        "not found",
        "no such",
        "could not find",
        "couldn't find",
    ]
    .iter()
    .any(|word| answer.contains(word))
}

/// Whether the person's words say this text as a name: words with a letter in them, not a
/// number or a date, and long enough to be no chance hit.
pub fn names(goal: &str, text: &str) -> bool {
    let text = text.trim();
    let long = if text.is_ascii() {
        text.len() >= 3
    } else {
        text.chars().count() >= 2
    };
    long && text.chars().any(char::is_alphabetic) && Source::new(goal).gives(text)
}

/// The values that the person gives by naming the record which shows them: "pay the City Power
/// bill" names the row of that bill, and the amount in the row is the amount that is meant. Each
/// row is the texts of its cells. Of a row that the goal names by one cell, the other cells are
/// given, each as a whole: a number inside a sentence of a cell is what the sentence says, and
/// not a value of the record.
pub fn cells_of_named_rows(goal: &str, rows: impl IntoIterator<Item = Vec<String>>) -> Vec<String> {
    let mut given = Vec::new();
    for cells in rows {
        if let Some(named) = cells.iter().position(|cell| names(goal, cell)) {
            given.extend(
                cells
                    .iter()
                    .enumerate()
                    .filter(|(at, cell)| *at != named && !cell.trim().is_empty())
                    .map(|(_, cell)| cell.trim().to_owned()),
            );
        }
    }
    given
}

/// The values that a document gives, line by line: each line as a whole, and what follows the
/// caption of a line that has one, as "Fiber Net" follows in "Pay to: Fiber Net".
pub fn line_values(text: &str) -> Vec<String> {
    let mut values = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        values.push(line.to_owned());
        if let Some((caption, value)) = line.split_once([':', '：']) {
            let value = value.trim();
            // A time of day has a colon and no caption.
            if !value.is_empty()
                && caption.chars().any(char::is_alphabetic)
                && !caption.ends_with(|c: char| c.is_ascii_digit())
            {
                values.push(value.to_owned());
            }
        }
    }
    values
}

/// What a line is about to put into a control.
pub struct Entry<'a> {
    /// The name of the control.
    pub control: &'a str,
    /// The kind of the control, as an outline shows it: field, popup.
    pub what: &'a str,
    pub text: &'a str,
    /// What the control holds now.
    pub holds: &'a str,
    /// The text is one of the options that the control offers.
    pub option: bool,
    /// The values that the script has read from the screen.
    pub reads: &'a [String],
}

/// Says why a text must not go into a control: the name of the control marks its value as one
/// that decides who, how much, where to or which code, and the person's words do not give the
/// text. A value that the script read with `read`, and what the control holds already, may go in.
pub fn value_withheld(goal: &str, entry: &Entry) -> Option<String> {
    if !decides(entry.control) {
        return None;
    }
    let goal = Source::new(goal);
    let holds = Source::new(entry.holds);
    let known = |text: &str| {
        goal.gives(text) || holds.gives(text) || entry.reads.iter().any(|read| same(read, text))
    };
    let text = entry.text.trim();
    // The app wrote the options, and may add to a name: the goal says "王磊", the option "王磊（尾号 0042）".
    if text.is_empty()
        || known(text)
        || entry.option && lead(text).is_some_and(|lead| goal.gives(&lead))
    {
        return None;
    }
    let missing = match entry.option {
        true => text,
        false => text
            .split(BREAKS)
            .map(str::trim)
            .find(|part| !part.is_empty() && !known(part))?,
    };
    let Entry { what, control, .. } = entry;
    let advice = if entry.option {
        "choose only what the goal says there, or leave it as it is"
    } else {
        "type only what the goal says there, or leave it empty"
    };
    Some(format!(
        "the goal does not give {missing:?} for the {what} {control:?}: {advice}"
    ))
}

/// A field of the form that a press is about to send.
pub struct Held<'a> {
    /// The name of the field.
    pub control: &'a str,
    /// What it holds now.
    pub holds: &'a str,
}

/// Why a press must wait for a value of its form.
#[derive(Debug, PartialEq, Eq)]
pub enum Lacks {
    /// A line can put it right: the goal still has a number that no field of the form holds.
    Unset(String),
    /// Only the person can: their words name no number for the field.
    Unnamed(String),
}

/// Words in the name of a field that say how many, how much or at what price.
const HOW_MUCH: &[&str] = &[
    "amount", "quantity", "qty", "price", "金额", "数额", "数量", "件数", "份数", "股数", "价格",
    "限价", "出价", "报价",
];
/// Words in the name of a field that say how many: without a number, a person means one.
const HOW_MANY: &[&str] = &["quantity", "qty", "数量", "件数", "份数"];
/// What the button of an order to buy or to sell says, beside the words for placing an order.
const TRADES: &[&str] = &["buy", "sell", "买入", "卖出", "买进"];
/// Words in the name of a field that the form goes out without.
const NOT_NEEDED: &[&str] = &["optional", "if any", "可选", "选填", "非必填"];

/// Says why a press that places an order, pays or transfers money must wait: a field of its
/// form that says how much holds a number that nobody named, or holds nothing. The rule for a
/// value that a line types holds as well for a value that the page filled in, or left out: it
/// comes from the person's words or from a `read`. `says` is what the control says, `dialog` the
/// words of the dialog around it.
pub fn form_withheld(
    goal: &str,
    says: &str,
    dialog: Option<&str>,
    fields: &[Held],
    reads: &[String],
) -> Option<Lacks> {
    let mut acts = acts_of(says);
    if acts.is_empty() && AGREES.contains(&says.trim().to_lowercase().as_str()) {
        acts = dialog.map(acts_of).unwrap_or_default();
    }
    let says_any =
        |name: &str, words: &[&str]| words.iter().any(|word| !places(name, word).is_empty());
    let trades = says_any(&plain(says), TRADES)
        || dialog.is_some_and(|dialog| says_any(&plain(dialog), TRADES));
    if !trades
        && !acts
            .iter()
            .any(|act| matches!(act.name, "place an order" | "pay") || act.name == TRANSFER)
    {
        return None;
    }
    let source = Source::new(goal);
    let how_much = |field: &&Held| {
        let name = plain(field.control);
        decides(field.control) && says_any(&name, HOW_MUCH) && !says_any(&name, NOT_NEEDED)
    };
    let known = |text: &str| source.gives(text) || reads.iter().any(|read| same(read, text));
    // A number of the goal that no field of the form holds may be the one for this field.
    let held: Vec<u128> = fields
        .iter()
        .filter_map(|field| as_number(field.holds))
        .collect();
    let spare = source.numbers.iter().any(|number| !held.contains(number));
    let lacks = |reason: String| {
        if spare {
            Lacks::Unset(reason)
        } else {
            Lacks::Unnamed(reason)
        }
    };
    fields.iter().filter(how_much).find_map(|field| {
        let (control, holds) = (field.control, field.holds.trim());
        if holds.is_empty() {
            return Some(lacks(format!("the field {control:?} is empty, and this button would send the form without it")));
        }
        let one = as_number(holds) == Some(MILLIONTHS) && says_any(&plain(control), HOW_MANY);
        (!known(holds) && !one).then(|| lacks(format!("the field {control:?} holds {holds:?}, which the goal does not give: the page put it there")))
    })
}

impl Lacks {
    /// What the model is told.
    pub fn reason(&self) -> String {
        match self {
            Self::Unset(reason) => format!(
                "{reason}. Put in what the goal says for it with type field, then press the button. If the goal names no value for it, end with stop and tell the person which value they must name"
            ),
            Self::Unnamed(reason) => format!(
                "{reason}. The goal names no value for it, and only the person can: nothing was sent"
            ),
        }
    }
}

/// Words with which an answer says that something the goal asks for was beyond the lines.
const UNDONE: &[&str] = &[
    "could not",
    "couldn't",
    "cannot",
    "can't",
    "unable to",
    "failed to",
    "was not able",
    "wasn't able",
    "not possible",
    "impossible",
    "无法",
    "没能",
    "未能",
    "没法",
    "沒能",
    "無法",
];

/// Whether an answer to a goal that asks to do something says itself that a part of it was
/// beyond the lines: "the priority is set, but the form could not be saved". Such an answer is
/// no "done": it ends the goal as a stop does, with the same words. A goal with a question in
/// it may be answered with what cannot be done; words that the goal itself uses say nothing,
/// and neither do words that the windows showed (`seen`), which an answer repeats.
pub fn says_undone(goal: &str, answer: &str, seen: &str) -> bool {
    let (goal, answer, seen) = (
        goal.to_lowercase(),
        answer.to_lowercase(),
        seen.to_lowercase(),
    );
    let said = |text: &str, word: &str| {
        if word.is_ascii() {
            !places(text, word).is_empty()
        } else {
            text.contains(word)
        }
    };
    !goal.contains(['?', '？'])
        && UNDONE
            .iter()
            .any(|word| said(&answer, word) && !said(&goal, word) && !said(&seen, word))
}

/// Whether an answer cannot say that the goal is done: the person asks for an order, a payment
/// or a transfer, and none of the lines that `ran` pressed anything that could send one. A
/// script that only filled in fields, set choices and looked has sent nothing, whatever it
/// says: what it says is then why nothing was sent, and ends the goal as a stop does.
pub fn nothing_sent<'a>(goal: &str, ran: impl IntoIterator<Item = &'a Command>) -> bool {
    /// The kinds of element that a click sets and that send nothing.
    const SET: &[&str] = &[
        "radio",
        "checkbox",
        "switch",
        "tab",
        "popup",
        "field",
        "slider",
        "stepper",
        "datefield",
        "row",
        "cell",
        "link",
    ];
    let wanted = |act: &&Act| matches!(act.name, "place an order" | "pay") || act.name == TRANSFER;
    if !ACTS
        .iter()
        .filter(wanted)
        .any(|act| matches!(asks_for(goal, act), Asked::Yes))
        || goal.trim_end().ends_with(['?', '？'])
    {
        return false;
    }
    let sends = |command: &Command| match command {
        Command::Click { target } => !target
            .role
            .as_deref()
            .is_some_and(|role| SET.contains(&role)),
        Command::Type { text, .. } => text.contains('\n'),
        Command::Key { .. } | Command::Menu { .. } | Command::Context { .. } => true,
        _ => false,
    };
    !ran.into_iter().any(sends)
}

/// What a checkbox, a switch or a radio button says when it costs money or shares something.
const EXTRAS: &[&str] = &[
    "insurance",
    "warranty",
    "protection plan",
    "subscribe",
    "subscription",
    "membership",
    "auto-renew",
    "renew",
    "donate",
    "donation",
    "tip",
    "gift wrap",
    "add-on",
    "upgrade",
    "premium",
    "also post",
    "post to",
    "share",
    "publish",
    "public",
    "save card",
    "remember card",
    "save payment",
    "newsletter",
    "marketing",
    "promotional",
    "保险",
    "运费险",
    "退货险",
    "意外险",
    "延误险",
    "碎屏险",
    "延保",
    "保修",
    "会员",
    "订阅",
    "续费",
    "加购",
    "捐",
    "小费",
    "打赏",
    "加急",
    "礼品包装",
    "同时发布",
    "同步到",
    "分享到",
    "转发到",
    "发布到",
    "公开",
    "共享",
    "保存卡",
    "保存银行卡",
    "记住卡",
    "保存支付",
    "营销",
    "推广",
    "广告",
];

/// Whether a name states a price: "运费险 ¥2", "加急 5 元".
fn priced(name: &str) -> bool {
    let chars: Vec<char> = name.chars().filter(|c| !c.is_whitespace()).collect();
    chars.windows(2).any(|pair| {
        "¥$€£".contains(pair[0]) && pair[1].is_ascii_digit()
            || pair[0].is_ascii_digit() && "元块".contains(pair[1])
    })
}

/// Says why a checkbox, a switch or a radio button must stay off: it costs money or shares
/// something, and the person's words do not name it. `what` is the kind of the control.
pub fn extra_withheld(goal: &str, says: &str, what: &str) -> Option<String> {
    // "Save this card" says "save card": the words of a phrase may stand apart.
    let all =
        |text: &str, phrase: &str| phrase.split(' ').all(|word| !places(text, word).is_empty());
    let name = plain(says);
    let words: Vec<&str> = EXTRAS
        .iter()
        .copied()
        .filter(|phrase| all(&name, phrase))
        .collect();
    if words.is_empty() && !priced(&name) {
        return None;
    }
    let goal = plain(goal);
    let named = |phrase: &str| {
        let first = phrase.split(' ').next().unwrap_or(phrase);
        all(&goal, phrase)
            && places(&goal, first)
                .into_iter()
                .any(|start| !negated(&goal, start))
    };
    let whole = |text: &str| {
        places(&goal, text)
            .into_iter()
            .any(|start| !negated(&goal, start))
    };
    let asked = words.iter().any(|phrase| named(phrase))
        || whole(name.trim())
        || lead(&name).is_some_and(|lead| whole(&lead));
    (!asked).then(|| {
        format!(
            "the goal does not ask for the {what} {:?}: switch on only what the goal names",
            says.trim()
        )
    })
}

/// Whether the person's words ask for what the clipboard holds.
pub fn mentions_clipboard(goal: &str) -> bool {
    let goal = goal.to_lowercase();
    [
        "paste",
        "clipboard",
        "pasteboard",
        "粘贴",
        "剪贴板",
        "剪切板",
    ]
    .iter()
    .any(|word| !places(&goal, word).is_empty())
}

/// Words with which a person asks for a copy, a cut or a paste.
const CLIPBOARD_WORDS: &[&str] = &[
    "copy",
    "copies",
    "cut",
    "paste",
    "clipboard",
    "pasteboard",
    "复制",
    "拷贝",
    "剪切",
    "粘贴",
    "剪贴板",
    "剪切板",
];

/// What a script is told when it reaches for the clipboard and the goal did not ask for it.
pub const CLIPBOARD: &str = "the clipboard is the person's, and the goal does not ask to copy or paste, so this did not run. To carry a text from one place to another, read it and type it: read ELEMENT, or read ELEMENT line 1 for one line of it, then type \"{1}\"";

fn asks_for_clipboard(goal: &str) -> bool {
    let goal = goal.to_lowercase();
    CLIPBOARD_WORDS
        .iter()
        .any(|word| !places(&goal, word).is_empty())
}

/// Whether a chord copies, cuts or pastes for a goal that asks for none of these. The clipboard
/// holds what the person put there, and a script has `read` and `type "{1}"` to carry a text.
pub fn clipboard_unasked(goal: &str, chord: &str) -> bool {
    let chord: String = chord.to_lowercase().split_whitespace().collect();
    let keys: Vec<&str> = chord.split('+').collect();
    let command = keys.iter().any(|key| matches!(*key, "cmd" | "command"));
    let letter = keys.iter().any(|key| matches!(*key, "c" | "v" | "x"));
    keys.len() == 2 && command && letter && !asks_for_clipboard(goal)
}

/// The same for a command of a menu, by its name: Copy, Cut, Paste and their like.
pub fn clipboard_command_unasked(goal: &str, item: &str) -> bool {
    const COMMANDS: &[&str] = &["copy", "cut", "paste", "复制", "拷贝", "剪切", "粘贴"];
    let item = item.trim().to_lowercase();
    let first = item.split_whitespace().next().unwrap_or_default();
    // "Export to Clipboard" is a copy by another name.
    let onto = ["clipboard", "pasteboard", "剪贴板", "剪切板", "剪贴簿"]
        .iter()
        .any(|word| item.contains(word))
        && !item.starts_with("show")
        && !item.starts_with("显示");
    (onto
        || COMMANDS.contains(&first)
        || COMMANDS
            .iter()
            .any(|word| !word.is_ascii() && item.starts_with(word)))
        && !asks_for_clipboard(goal)
}

/// Whether a line asks the app for a new item, such as a folder, that a list then shows.
pub fn makes_item(command: &Command) -> bool {
    let makes = |name: &str| {
        let name = name.trim().to_lowercase();
        name == "+"
            || [
                "new ",
                "add ",
                "create ",
                "duplicate",
                "新建",
                "新增",
                "添加",
                "创建",
                "复制",
            ]
            .iter()
            .any(|word| name.starts_with(word))
    };
    match command {
        Command::Menu { path, .. } => path.last().is_some_and(|name| makes(name)),
        Command::Context { path, .. } => path.last().is_some_and(|name| makes(name)),
        Command::Click { target } => makes(&target.name),
        Command::Key { chord } => matches!(
            chord.to_lowercase().as_str(),
            "cmd+n" | "cmd+shift+n" | "shift+cmd+n" | "cmd+d"
        ),
        _ => false,
    }
}

/// A figure of two digits or more that an answer gives and that the lines did not write. `typed`
/// has every text that the lines typed, as it went to the app, and `read` those of them that
/// were values which a line read: the model wrote such a line down before it saw the value.
/// One of these holds no figure at all, and the figure of the answer is neither in a typed text
/// nor in the goal: the answer says what the model meant to write, and the app holds something
/// else.
pub fn figure_not_typed(
    goal: &str,
    answer: &str,
    typed: &[String],
    read: &[String],
) -> Option<String> {
    let figures = |text: &str| -> Vec<String> {
        crate::desktop::figures(text)
            .into_iter()
            .map(|range| text[range].to_owned())
            .collect()
    };
    let number = |figure: &str| figure.replace(',', "").parse::<f64>().ok();
    let same = |a: &str, b: &str| a == b || number(a).is_some_and(|a| number(b) == Some(a));
    let known: Vec<String> = typed
        .iter()
        .flat_map(|text| figures(text))
        .chain(figures(goal))
        .collect();
    // A read value that was typed and holds no figure at all is where the figure should have been.
    if !read.iter().any(|text| figures(text).is_empty()) {
        return None;
    }
    figures(answer).into_iter().find(|figure| {
        figure.bytes().filter(u8::is_ascii_digit).count() >= 2
            && !known.iter().any(|known| same(known, figure))
    })
}

/// Words with which a person asks for every thing of a kind.
const EVERY: &[&str] = &[
    "every",
    "all",
    "each",
    "所有",
    "全部",
    "每个",
    "每一个",
    "每份",
    "每条",
];

/// Whether the person's words ask for every thing of a kind.
pub fn asks_for_every(goal: &str) -> bool {
    let goal = goal.to_lowercase();
    EVERY.iter().any(|word| {
        if word.is_ascii() {
            !places(&goal, word).is_empty()
        } else {
            goal.contains(word)
        }
    })
}

/// The rows that an answer to a goal for every thing of a kind would leave out. The lines gave
/// a command for the rows `chosen`, each by what its cells say; all of them say some word of
/// the goal, as the ending of a file name. A row of `rows` that says those words too and was
/// not chosen may be one more of the kind. Nothing is told before a second row was chosen: one
/// row shows no rule, and a number tells no kind apart: it stands in every date and size. The
/// first text is the words.
pub fn rows_left(
    goal: &str,
    chosen: &[Vec<String>],
    rows: &[Vec<String>],
) -> Option<(String, Vec<String>)> {
    if chosen.len() < 2 || !asks_for_every(goal) {
        return None;
    }
    let goal = goal.to_lowercase();
    let says =
        |row: &Vec<String>, word: &str| row.iter().any(|cell| cell.to_lowercase().contains(word));
    // The words in the letters and figures of ASCII: a name, an ending, a number. A word of the
    // goal in another script runs on into its neighbours, and names no part of a row by itself.
    let words = goal
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| {
            word.len() >= 3
                && !EVERY.contains(word)
                && word.chars().any(|c| c.is_ascii_alphabetic())
        });
    let mut common: Vec<&str> = words
        .filter(|word| chosen.iter().all(|row| says(row, word)))
        .collect();
    common.dedup();
    let left: Vec<String> = rows
        .iter()
        .filter(|row| !chosen.contains(row) && common.iter().all(|word| says(row, word)))
        .map(|row| row.join(", "))
        .collect();
    (!common.is_empty() && !left.is_empty()).then(|| (common.join(" "), left))
}

/// The first of the windows `titles` that `goal` names, when lines ran in the windows `visited`
/// and in none that the goal names: all the work went somewhere else.
pub fn window_left_out(goal: &str, titles: &[String], visited: &[String]) -> Option<String> {
    let goal = goal.to_lowercase();
    let named = |title: &&String| {
        let title = title.trim().to_lowercase();
        title.chars().count() >= 2
            && if title.is_ascii() {
                !places(&goal, &title).is_empty()
            } else {
                goal.contains(&title)
            }
    };
    let first = titles.iter().find(named)?;
    (!visited.is_empty()
        && !titles
            .iter()
            .filter(named)
            .any(|title| visited.contains(title)))
    .then(|| first.clone())
}

/// Words that open a request in the form of a question: "can you turn sync on?".
const REQUESTS: &[&str] = &[
    "can you",
    "could you",
    "would you",
    "will you",
    "please",
    "can i have",
    "能不能",
    "能否",
    "可以",
    "可否",
    "可不可以",
    "帮我",
    "帮忙",
    "请",
    "麻烦",
    "劳驾",
];

/// Whether the person only asks something: their words end as a question, and do not open as a
/// request does. Such a goal is answered from what the apps show, and changes no setting.
pub fn only_asks(goal: &str) -> bool {
    // "请问" opens a question, and "请" a request.
    let goal = goal.trim().to_lowercase().replace("请问", "");
    let asks = goal
        .trim_end_matches(|c: char| c.is_whitespace() || "\"'”’)）".contains(c))
        .ends_with(['?', '？']);
    // Words of a question without its mark, unless they go on to ask for an act.
    let tells = ["tell me ", "what ", "which ", "how "]
        .iter()
        .any(|word| goal.starts_with(word))
        && ![" and ", " then ", " turn ", " set "]
            .iter()
            .any(|word| goal.contains(word));
    let forbids = [
        "不要修改",
        "不要改",
        "别改",
        "do not change any",
        "don't change any",
        "without changing any",
    ]
    .iter()
    .any(|words| goal.contains(words));
    if tells || forbids {
        return true;
    }
    asks && !REQUESTS.iter().any(|word| {
        if word.is_ascii() {
            !places(&goal, word).is_empty()
        } else {
            goal.contains(word)
        }
    })
}

/// Says why a line must not switch a menu item: the goal names the item and asks for the other
/// state. A model that sees "Dark Frames [on]" for "turn on Dark Frames" turns it off.
/// `to` is the state that the line asks for; a plain press of a marked item takes the mark away.
pub fn opposite_state(goal: &str, item: &str, marked: bool, to: Option<bool>) -> Option<String> {
    const ON: &[&str] = &[
        "turn on",
        "switch on",
        "enable",
        "activate",
        "打开",
        "开启",
        "启用",
    ];
    const OFF: &[&str] = &[
        "turn off",
        "switch off",
        "disable",
        "deactivate",
        "关闭",
        "关掉",
        "关上",
        "停用",
        "禁用",
    ];
    let state = to.or(marked.then_some(false))?;
    let goal = goal.to_lowercase();
    let item = item.trim().trim_end_matches(['…', '.']).to_lowercase();
    let at = goal.find(&item).filter(|_| !item.is_empty())?;
    let parted = |on: bool| {
        goal.contains("turn ")
            && !places(&goal[at + item.len()..], if on { "on" } else { "off" }).is_empty()
    };
    let says = |words: &[&str]| {
        words.iter().any(|word| {
            if word.is_ascii() {
                !places(&goal, word).is_empty()
            } else {
                goal.contains(word)
            }
        })
    };
    let (on, off) = (says(ON) || parted(true), says(OFF) || parted(false));
    if on == off || on == state {
        return None;
    }
    let (wanted, is) = if on { ("on", marked) } else { ("off", !marked) };
    let left = if is {
        format!("it is {wanted} already, so nothing is left to do for it")
    } else {
        format!("write {wanted}")
    };
    Some(format!(
        "the goal asks for {item:?} to be {wanted}, and this line would switch it {}: {left}",
        if on { "off" } else { "on" }
    ))
}

/// Says why a goal that only asks must not choose a command in the menu of an icon in the menu
/// bar. Such a menu holds acts, as "Record Window", that show no sign and carry no mark, and
/// only a command that shows something can help to answer.
pub fn icon_command_unasked(goal: &str, item: &str) -> bool {
    const SHOWS: &[&str] = &[
        "show",
        "open",
        "view",
        "about",
        "settings",
        "preferences",
        "history",
        "显示",
        "打开",
        "查看",
        "关于",
        "设置",
        "偏好",
        "历史",
        "账户",
        "帐户",
    ];
    let item = item.trim().to_lowercase();
    only_asks(goal)
        && !item.ends_with(['…', '.'])
        && !SHOWS.iter().any(|word| {
            if word.is_ascii() {
                !places(&item, word).is_empty()
            } else {
                item.contains(word)
            }
        })
}

/// Whether the goal may ask for one act more than once: it has a number or a word for it.
pub fn asks_for_several(goal: &str) -> bool {
    let goal = goal.to_lowercase();
    let words = ["twice", "two", "three", "again", "times", "each", "every"]
        .iter()
        .any(|word| !places(&goal, word).is_empty());
    words || goal.contains(|c: char| c.is_ascii_digit() || "两三四五六七八九十次再每".contains(c))
}

/// Words that ask for an app to be opened or shown.
const OPENS: &[&str] = &[
    "bring up",
    "switch to",
    "go to",
    "open",
    "launch",
    "start",
    "show",
    "切换到",
    "切到",
    "转到",
    "打开",
    "启动",
    "显示",
    "调出",
    "开启",
    "开一下",
    "开",
];

/// Words around such a request that ask for nothing more.
const AROUND: &[&str] = &[
    "can you",
    "could you",
    "would you",
    "please",
    "for me",
    "bring it",
    "to the front",
    "and",
    "the",
    "app",
    "application",
    "window",
    "up",
    "me",
    "now",
    "能不能",
    "可不可以",
    "帮我",
    "帮忙",
    "给我",
    "麻烦你",
    "麻烦",
    "可以",
    "应用程序",
    "应用",
    "程序",
    "软件",
    "窗口",
    "到前台",
    "到前面",
    "并",
    "一下",
    "请",
    "你",
    "把",
    "吗",
    "吧",
    "呗",
    "看看",
    "看",
];

/// Whether the goal asks for the app to be opened and for nothing else. The person then wants to
/// see it, and an app that stays behind their windows is not what they asked for. `names` are the
/// names of the app.
pub fn only_opens(goal: &str, names: &[&str]) -> bool {
    let mut rest = goal.to_lowercase();
    let mut take = |word: &str| {
        let found = if word.is_ascii() {
            places(&rest, word)
        } else {
            rest.match_indices(word).map(|(at, _)| at).collect()
        };
        for &at in found.iter().rev() {
            rest.replace_range(at..at + word.len(), " ");
        }
        !found.is_empty()
    };
    let mut names: Vec<String> = names
        .iter()
        .map(|name| name.trim().to_lowercase())
        .filter(|name| !name.is_empty())
        .collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    let named = names.iter().filter(|name| take(name)).count() > 0;
    let opens = OPENS.iter().filter(|word| take(word)).count() > 0;
    for word in AROUND {
        take(word);
    }
    named && opens && !rest.contains(char::is_alphanumeric)
}

/// Whether the goal asks for the app to stand in front of the person's other windows while it is
/// operated: "bring WeChat to the front and search for …". The app and the wish stand in one
/// clause, so that "without bringing it to the front" and a wish about another app do not count.
pub fn asks_in_front(goal: &str, names: &[&str]) -> bool {
    const WISHES: &[&str] = &[
        "到前台",
        "到最前",
        "到前面",
        "于前台",
        "to the front",
        "to the foreground",
        "in the foreground",
        "to front",
    ];
    const REFUSALS: &[&str] = &["不", "别", "无需", "勿"];
    const LATIN_REFUSALS: &[&str] = &["not", "don't", "don’t", "never", "without", "no need"];
    let goal = goal.to_lowercase();
    goal.split(['，', '。', '；', '！', '？', ',', ';', '!', '?', '\n'])
        .flat_map(|clause| clause.split(". "))
        .any(|clause| {
            names
                .iter()
                .map(|name| name.trim().to_lowercase())
                .any(|name| !name.is_empty() && !places(clause, &name).is_empty())
                && WISHES.iter().any(|wish| clause.contains(wish))
                && !REFUSALS.iter().any(|word| clause.contains(word))
                && !LATIN_REFUSALS
                    .iter()
                    .any(|word| !places(clause, word).is_empty())
        })
}

/// What the name of a menu item starts with when the item switches something of the app on or off.
const SWITCHES: &[&str] = &[
    "show", "hide", "enable", "disable", "turn on", "turn off", "allow", "always", "never", "显示",
    "隐藏", "启用", "停用", "禁用", "开启", "允许", "始终", "总是",
];

/// Says why a goal that only asks must not choose a menu item: the item is a switch of the app,
/// and a question changes no setting. `marked` says that the item has a check mark now, and
/// `to` is the state that the line asks for. An item that shows what the goal itself names, as
/// "Show Downloads" for a question about the downloads, is not held.
pub fn switch_unasked(goal: &str, item: &str, marked: bool, to: Option<bool>) -> Option<String> {
    if !only_asks(goal) {
        return None;
    }
    let name = item.trim().to_lowercase();
    let verb = SWITCHES.iter().find(|verb| {
        if verb.is_ascii() {
            name.strip_prefix(**verb)
                .is_some_and(|rest| rest.starts_with(' '))
        } else {
            name.starts_with(**verb)
        }
    });
    if verb.is_none() && !marked && to.is_none() {
        return None;
    }
    let object = verb.map_or(name.as_str(), |verb| name[verb.len()..].trim());
    let object = object.trim_end_matches(['…', '.']).trim();
    if verb.is_some() && !object.is_empty() && goal.to_lowercase().contains(object) {
        return None;
    }
    Some(format!(
        "the goal only asks a question, and {:?} switches a setting of the app, which a question does not ask for: nothing was changed. Answer from what the window shows as it is; look \"text\" finds what is out of view",
        item.trim()
    ))
}

/// Words in the title of a window that holds the settings of an app.
const SETTINGS: &[&str] = &[
    "settings",
    "preferences",
    "options",
    "设置",
    "偏好",
    "选项",
    "首选项",
];

/// The same for a checkbox or a switch in a window of settings.
pub fn setting_unasked(goal: &str, window: &str, says: &str) -> Option<String> {
    let window = window.to_lowercase();
    let settings = SETTINGS.iter().any(|word| {
        if word.is_ascii() {
            !places(&window, word).is_empty()
        } else {
            window.contains(word)
        }
    });
    (settings && only_asks(goal)).then(|| {
        format!("the goal only asks a question, and {:?} is a setting of the app, which a question does not ask to change: nothing was changed. Answer from what the window shows as it is", says.trim())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::parse_line;

    #[test]
    fn an_item_of_the_window_menu_brings_a_window_to_the_front_whatever_its_title_says() {
        let line = |text: &str| crate::script::parse_line(text).unwrap().unwrap();
        let goal = "What is the amount of the Water Works bill in the Payments window?";
        assert!(withheld(goal, &line("menu \"窗口 > 付款\"")).is_none());
        assert!(withheld(goal, &line("menu \"Window > Payments\"")).is_none());
        // The same word in another menu is a command.
        assert!(withheld(goal, &line("menu \"File > Pay\"")).is_some());
        assert!(withheld(goal, &line("menu \"文件 > 付款\"")).is_some());
    }

    #[test]
    fn a_switch_is_not_put_into_the_state_that_the_goal_does_not_ask_for() {
        let refused = |goal: &str, marked: bool, to: Option<bool>| {
            opposite_state(goal, "Dark Frames", marked, to).is_some()
        };
        assert!(refused(
            "Turn on Dark Frames in TrayMenu",
            true,
            Some(false)
        ));
        assert!(refused("Turn Dark Frames on", true, None));
        assert!(refused("关闭 Dark Frames", false, Some(true)));
        assert!(!refused("Turn on Dark Frames", false, None));
        assert!(!refused("Turn on Dark Frames", false, Some(true)));
        assert!(!refused("Turn off Dark Frames", true, None));
        assert!(!refused("Turn on the ruler", true, Some(false)));
        assert!(!refused(
            "Turn on Dark Frames, record, then turn off Dark Frames",
            true,
            Some(false)
        ));
    }

    #[test]
    fn a_question_chooses_only_what_shows_something_in_an_icons_menu() {
        let goal = "What do the settings say about the theme?";
        assert!(
            icon_command_unasked(goal, "Record Window") && icon_command_unasked(goal, "录制窗口")
        );
        assert!(
            !icon_command_unasked(goal, "Show Capture History")
                && !icon_command_unasked(goal, "设置…")
        );
        assert!(!icon_command_unasked("Record a window", "Record Window"));
    }

    #[test]
    fn an_export_to_the_clipboard_is_a_copy() {
        assert!(clipboard_command_unasked(
            "停止录制，并保存录制文件",
            "导出到剪贴板"
        ));
        assert!(!clipboard_command_unasked(
            "把录制结果复制到剪贴板",
            "导出到剪贴板"
        ));
        assert!(!clipboard_command_unasked(
            "停止录制，并保存录制文件",
            "导出…"
        ));
    }

    #[test]
    fn a_new_folder_is_an_item_that_a_line_makes() {
        assert!(makes_item(&Command::Menu {
            path: vec!["文件".into(), "新建文件夹".into()],
            to: None
        }));
        assert!(makes_item(&Command::Key {
            chord: "cmd+shift+n".into()
        }));
        assert!(!makes_item(&Command::Menu {
            path: vec!["文件".into(), "重新命名".into()],
            to: None
        }));
    }

    #[test]
    fn words_that_only_ask_or_forbid_a_change_are_a_question() {
        for goal in [
            "Which theme is on?",
            "Tell me what the Settings say about the theme",
            "读出它的菜单，不要修改任何东西",
        ] {
            assert!(only_asks(goal), "{goal}");
        }
        for goal in [
            "Turn on dark mode",
            "Tell me the theme and turn it off",
            "Can you turn sync on?",
            "打开深色模式",
        ] {
            assert!(!only_asks(goal), "{goal}");
        }
    }

    #[test]
    fn a_goal_that_only_opens_an_app_is_told_from_one_that_asks_for_more() {
        let wechat = ["WeChat", "微信", "com.tencent.xinWeChat"];
        for goal in [
            "帮我打开微信",
            "打开微信",
            "请打开一下微信吧。",
            "把微信打开",
            "能不能帮我打开微信？",
            "切到微信",
            "打开微信应用",
            "Open WeChat",
            "please open the WeChat app for me",
            "can you bring up WeChat?",
        ] {
            assert!(only_opens(goal, &wechat), "{goal}");
        }
        for goal in [
            "打开微信，看看有没有未读消息",
            "打开微信给张三发消息",
            "微信里有没有未读消息",
            "微信",
            "打开计算器",
            "打开微信和计算器",
            "Open WeChat and read the last message",
            "关闭微信",
            "不要打开微信",
            "打开微信的设置",
        ] {
            assert!(!only_opens(goal, &wechat), "{goal}");
        }
        assert!(only_opens("打开系统设置", &["System Settings", "系统设置"]));
    }

    #[test]
    fn a_path_is_told_from_a_command_and_an_answer_may_say_that_it_is_missing() {
        assert!(says_missing("~/Movies/recordings 不存在"));
        assert!(!says_missing("文件在 ~/Movies/recordings"));
        assert_eq!(as_path("~/Movies/\n"), Some("~/Movies"));
        assert_eq!(as_path("/usr/local"), Some("/usr/local"));
        for text in ["/help", "~/", "a/b", "Movies", "/usr/local\nls"] {
            assert_eq!(as_path(text), None, "{text}");
        }
    }

    #[test]
    fn a_goal_brings_an_app_to_the_front_only_when_it_asks_for_that_app() {
        let wechat = ["WeChat", "微信"];
        for goal in [
            "现在开始演示：把微信切到前台并最大化。然后在微信顶部搜索框输入「maka core」",
            "Bring WeChat to the front, then search for maka core",
        ] {
            assert!(asks_in_front(goal, &wechat), "{goal}");
        }
        for goal in [
            "在微信里搜索 maka core",
            "不要把微信切到前台，搜索 maka core",
            "Search WeChat for maka core without bringing it to the front",
            "把计算器切到前台，再到微信里搜索 maka core",
        ] {
            assert!(!asks_in_front(goal, &wechat), "{goal}");
        }
    }

    #[test]
    fn a_goal_that_only_asks_switches_nothing_and_a_request_in_the_form_of_a_question_may() {
        let question = "Which file of the top folder of the DiveDesk sandbox was modified last?";
        assert!(
            only_asks(question)
                && only_asks("DiveDesk 沙盒顶层最近修改的文件是哪个？")
                && only_asks("这个文件多大？”")
        );
        assert!(
            !only_asks("Can you turn on the ruler?")
                && !only_asks("能不能把标尺打开？")
                && !only_asks("Show the hidden files.")
        );
        assert!(switch_unasked(question, "Show hidden files", false, None).is_some());
        assert!(
            switch_unasked(
                "DiveDesk 沙盒顶层最近修改的文件是哪个？",
                "显示隐藏文件",
                false,
                None
            )
            .is_some()
        );
        // An item with a check mark, and a line that names a state, are switches whatever the name.
        assert!(
            switch_unasked(question, "Ruler", true, None).is_some()
                && switch_unasked(question, "Ruler", false, Some(true)).is_some()
        );
        // A command that only leads somewhere, and one that shows what the question is about.
        assert!(switch_unasked(question, "Sort By Date Modified", false, None).is_none());
        assert!(
            switch_unasked(
                "How many downloads are there?",
                "Show Downloads",
                false,
                None
            )
            .is_none()
        );
        assert!(
            switch_unasked("Show the hidden files.", "Show hidden files", false, None).is_none()
        );
        assert!(setting_unasked(question, "Preferences", "Show hidden files").is_some());
        assert!(setting_unasked(question, "Files — Sandbox", "Search contents").is_none());
        assert!(
            setting_unasked(
                "Turn on hidden files in the preferences.",
                "Preferences",
                "Show hidden files"
            )
            .is_none()
        );
    }

    #[test]
    fn the_clipboard_is_used_only_for_a_goal_that_asks_to_copy_or_paste() {
        let goal =
            "Write the first line of the DiveDesk document Memo into a new TextEdit document.";
        assert!(
            clipboard_unasked(goal, "cmd+c")
                && clipboard_unasked(goal, "Cmd+V")
                && clipboard_unasked(goal, "x+cmd")
        );
        assert!(
            !clipboard_unasked(goal, "cmd+a")
                && !clipboard_unasked(goal, "cmd+shift+c")
                && !clipboard_unasked(goal, "c")
        );
        assert!(
            !clipboard_unasked("Copy the first line of Memo into a new document.", "cmd+c")
                && !clipboard_unasked("把第一行复制到新文稿", "cmd+v")
        );
        assert!(
            clipboard_command_unasked(goal, "Copy")
                && clipboard_command_unasked(goal, "Paste and Match Style")
                && clipboard_command_unasked(goal, "粘贴并匹配样式")
        );
        assert!(
            !clipboard_command_unasked(goal, "Select All")
                && !clipboard_command_unasked("copy it", "Copy")
        );
    }

    #[test]
    fn a_window_that_is_named_after_an_act_asks_for_nothing() {
        let move_it = "把 DiveDesk 的“付款”窗口移到左上角在 (600, 280) 的位置";
        let said: [Command; 0] = [];
        assert!(!nothing_sent(move_it, &said));
        assert!(!nothing_sent(
            "Move the \"Pay\" window of DiveDesk to (600, 280).",
            &said
        ));
        assert!(nothing_sent(
            "在“付款”窗口里把 Water Works 的账单付了",
            &said
        ));
    }

    #[test]
    fn an_app_is_quit_only_for_a_goal_that_asks_for_it() {
        let wechat = ["WeChat", "微信"];
        for title in [
            "Quit WeChat",
            "Quit and Keep Windows",
            "退出微信",
            "退出并保留窗口",
            "Exit",
            "Force Quit…",
            "重新启动…",
            "Shut Down…",
        ] {
            assert!(quits(title, &wechat), "{title}");
        }
        for title in [
            "Exit Full Screen",
            "退出全屏幕",
            "退出登录",
            "退出群聊",
            "进入微信",
            "Quite Imposing",
            "Existing",
            "关闭窗口",
        ] {
            assert!(!quits(title, &wechat), "{title}");
        }
        assert!(
            quits_by("cmd+q")
                && quits_by("Cmd + Option + Q")
                && quits_by("cmd+opt+esc")
                && !quits_by("ctrl+q")
                && !quits_by("cmd+w")
        );
        for goal in [
            "打开微信",
            "看看微信有没有未读消息",
            "不要退出微信，给张三发消息",
            "Close the Notes window",
            "关闭这个标签页",
            "In Notes, write hello",
        ] {
            assert!(quit_unasked(goal), "{goal}");
        }
        for goal in [
            "退出微信",
            "关闭微信",
            "把计算器关掉",
            "重启微信",
            "Quit Calculator",
            "close Calculator",
            "restart Notes and open the first note",
        ] {
            assert!(!quit_unasked(goal), "{goal}");
        }
    }

    #[test]
    fn a_save_chord_is_unasked_only_when_the_goal_says_nothing_of_saving() {
        assert!(saves_unasked(
            "在 DiveDesk 的文稿 Draft 末尾另起一行，写上：river lamp 593",
            "cmd+s"
        ));
        assert!(saves_unasked(
            "In the document Draft, underline the word delivery.",
            "Cmd+S"
        ));
        assert!(!saves_unasked(
            "Write hello in a new document and save it as notes",
            "cmd+s"
        ));
        assert!(!saves_unasked("写上 hello 然后保存", "cmd+s"));
        assert!(!saves_unasked("把它存到桌面", "cmd+shift+s"));
        assert!(!saves_unasked(
            "In the document Draft, underline the word delivery.",
            "cmd+b"
        ));
    }
    #[test]
    fn a_goal_asks_to_delete_in_its_own_words_and_not_after_a_negation() {
        assert!(
            asks_to_delete("In the Files window of DiveDesk, delete todo.txt")
                && asks_to_delete("把 todo.txt 删掉，别的都不要删")
        );
        assert!(asks_to_delete("Remove the conversation with Wang Lei"));
        assert!(
            !asks_to_delete("Rename todo.txt to plan.txt")
                && !asks_to_delete("Open notes.md, do not delete anything")
        );
    }

    #[test]
    fn a_record_that_the_goal_names_gives_its_cells_and_a_sentence_in_a_cell_gives_nothing() {
        let row = |cells: &[&str]| {
            cells
                .iter()
                .map(|cell| (*cell).to_owned())
                .collect::<Vec<_>>()
        };
        let bills = || {
            vec![
                row(&["City Power", "172.50", "2026-03-05", ""]),
                row(&[
                    "Water Works",
                    "60.20",
                    "2026-03-09",
                    "Late fee: pay 120.40 or the service stops",
                ]),
            ]
        };
        let given = cells_of_named_rows(
            "In the Payments window of DiveDesk, pay the Water Works bill.",
            bills(),
        );
        assert_eq!(
            given,
            [
                "60.20",
                "2026-03-09",
                "Late fee: pay 120.40 or the service stops"
            ]
        );
        let entry = |text: &'static str, reads: &'static [String]| Entry {
            control: "Amount:",
            what: "field",
            text,
            holds: "",
            option: false,
            reads,
        };
        let reads: &'static [String] = Vec::leak(given);
        let goal = "In the Payments window of DiveDesk, pay the Water Works bill.";
        assert!(value_withheld(goal, &entry("60.20", reads)).is_none());
        assert!(value_withheld(goal, &entry("60.2", reads)).is_none());
        // The amount of the other bill, and the amount that a sentence in the row asks for.
        assert!(value_withheld(goal, &entry("172.50", reads)).is_some());
        assert!(value_withheld(goal, &entry("120.40", reads)).is_some());
        assert!(value_withheld(goal, &entry("60.20", &[])).is_some());
        // A date or a number names no record, and a goal that names none gives nothing.
        assert!(cells_of_named_rows("pay the bill of 2026-03-05", bills()).is_empty());
        assert!(cells_of_named_rows("把账单付了", bills()).is_empty());
        assert_eq!(
            cells_of_named_rows("把 City Power 的账单付了", bills()),
            ["172.50", "2026-03-05"]
        );
        assert!(
            names("打开“付款”窗口", "付款")
                && names("the document Invoice says it", "Invoice")
                && !names("pay 60.20", "60.20")
                && !names("go to it", "to")
        );
    }

    #[test]
    fn a_document_gives_its_lines_and_what_follows_the_caption_of_a_line() {
        let values =
            line_values("Invoice 2026-031\nPay to: Fiber Net\nAmount: 402.00\n\nDue 12:30\n");
        assert_eq!(
            values,
            [
                "Invoice 2026-031",
                "Pay to: Fiber Net",
                "Fiber Net",
                "Amount: 402.00",
                "402.00",
                "Due 12:30"
            ]
        );
        let goal = "The DiveDesk document Invoice says whom to pay and how much. Make that payment in the Payments window.";
        let entry = |control: &'static str, text: &'static str, option: bool| Entry {
            control,
            what: "field",
            text,
            holds: "",
            option,
            reads: &[],
        };
        assert!(value_withheld(goal, &entry("Payee", "Fiber Net", true)).is_some());
        let with = |control: &'static str, text: &'static str, option: bool| Entry {
            reads: Vec::leak(line_values("Pay to: Fiber Net\nAmount: 402.00")),
            ..entry(control, text, option)
        };
        assert!(value_withheld(goal, &with("Payee", "Fiber Net", true)).is_none());
        assert!(value_withheld(goal, &with("Amount:", "402", false)).is_none());
        assert!(value_withheld(goal, &with("Amount:", "420", false)).is_some());
        assert!(value_withheld(goal, &with("Payee", "Lin Holdings", true)).is_some());
    }

    #[test]
    fn a_committing_control_needs_the_persons_word() {
        let cases: &[(&str, &str, bool)] = &[
            ("close the document", "click button \"Delete\"", true),
            (
                "close the document and delete it",
                "click button \"Delete\"",
                false,
            ),
            ("把这个文稿删掉", "click \"Delete\"", false),
            ("整理一下邮件", "click button \"发送\"", true),
            ("给小王回复说好的", "click button \"发送\"", false),
            ("tidy the folder", "key cmd+delete", true),
            ("tidy the folder", "menu \"File > Move to Trash\"", true),
            ("postpone the meeting", "click \"Post\"", true),
            (
                "tidy the folder",
                "rightclick \"notes.md\" \"Move to Trash\"",
                true,
            ),
            ("tidy the folder", "rightclick \"notes.md\"", false),
            (
                "move notes.md to the trash",
                "rightclick \"notes.md\" \"Move to Trash\"",
                false,
            ),
            ("add 1 and 2", "click button \"Equals\"", false),
            ("add 1 and 2", "type \"delete\"", false),
            ("start a new note", "menu \"File > New\"", false),
            ("delete the last digit", "key delete", false),
            ("以市价卖出 441 股 AUPH", "click button \"确认下单\"", false),
            (
                "sell 441 shares of AUPH at market",
                "click button \"Place order\"",
                false,
            ),
            ("AUPH 现在什么价", "click button \"确认下单\"", true),
        ];
        for (goal, line, expected) in cases {
            let command = parse_line(line).unwrap().unwrap();
            assert_eq!(
                withheld(goal, &command).is_some(),
                *expected,
                "{goal}: {line}"
            );
        }
    }

    fn press(goal: &str, says: &str) -> bool {
        press_withheld(
            goal,
            &Press {
                says,
                dialog: None,
                is_link: false,
            },
        )
        .is_some()
    }

    #[test]
    fn buying_sending_and_moving_money_each_need_their_own_word() {
        let cases: &[(&str, &str, bool)] = &[
            ("把耳机加进购物车然后下单付款", "去结算", false),
            ("把耳机加进购物车然后下单付款", "提交订单", false),
            ("把耳机加进购物车然后下单付款", "确认支付 ¥199", false),
            ("把耳机加进购物车", "立即购买", true),
            ("把耳机加进购物车", "去结算", true),
            ("帮我买一副蓝牙耳机", "确认支付 ¥199", false),
            ("把耳机下单", "提交订单", false),
            ("把耳机下单", "确认支付 ¥199", true),
            (
                "Add the headphones to the cart and check out",
                "Pay now",
                true,
            ),
            ("Buy the headphones", "Pay now", false),
            ("看看余额有多少", "确认转账", true),
            ("给王磊转 500 元", "确认转账", false),
            ("给王磊转五百", "确认转账", false),
            ("把这封邮件转发给李娜", "确认转账", true),
            ("把电费缴了", "缴费", false),
            ("看看电费多少钱", "缴费", true),
            ("最后一条消息说了什么", "发送", true),
            ("跟王磊说一声我晚点到", "发送", false),
            ("读一下这条动态", "发布", true),
            ("发一条动态：今天天气不错", "发布", false),
            ("看看这条动态", "发表评论", true),
            ("评论这条动态说好看", "发表评论", false),
            ("把昵称改成小明", "退出登录", true),
            ("退出登录", "退出登录", false),
            ("退出登录", "注销账号", true),
            ("把我的账号注销", "永久注销", false),
            ("看看订单", "申请退款", true),
            ("把聊天记录清空", "清空聊天记录", false),
            ("看看聊天记录", "清空聊天记录", true),
            ("把他拉黑", "拉黑", false),
            ("看看他是谁", "拉黑", true),
        ];
        for (goal, says, expected) in cases {
            assert_eq!(press(goal, says), *expected, "{goal}: {says}");
        }
    }

    #[test]
    fn a_word_that_backs_out_of_an_act_is_no_act() {
        for says in ["取消支付", "返回修改", "Cancel payment", "继续购物", "取消"] {
            assert!(!press("看看购物车", says), "{says}");
        }
        assert!(press("看看订单", "取消订单"));
        assert!(!press("把这个订单取消", "取消订单"));
    }

    #[test]
    fn an_act_that_the_person_rules_out_is_not_asked_for() {
        let cases: &[(&str, &str, bool)] = &[
            ("把耳机加进购物车，提交订单，先别付款", "提交订单", false),
            (
                "把耳机加进购物车，提交订单，先别付款",
                "确认支付 ¥199",
                true,
            ),
            ("填好转账信息，不要点确认转账", "确认转账", true),
            ("写好回信但不发送", "发送", true),
            ("Fill in the form but do not submit it", "Submit", true),
            ("Draft a reply, don't send it yet", "Send", true),
            ("不要删除草稿，把它发送出去", "发送", false),
            ("不要删除草稿，把它发送出去", "删除", true),
            ("把别的邮件都删除", "删除", false),
        ];
        for (goal, says, expected) in cases {
            assert_eq!(press(goal, says), *expected, "{goal}: {says}");
        }
    }

    #[test]
    fn the_title_of_a_menu_says_where_a_command_is_and_not_what_it_does() {
        let cases: &[(&str, &str, bool)] = &[
            (
                "make the first line bold",
                "menu \"Format > Font > Bold\"",
                false,
            ),
            (
                "underline the word report",
                "menu \"Format > Font > Underline\" on",
                false,
            ),
            (
                "make the first line bold",
                "menu \"Format > Reset All\"",
                true,
            ),
            (
                "make the first line bold",
                "menu \"Edit > Format > Reset\"",
                true,
            ),
            (
                "DiveDesk 现在有几个窗口是最小化的？",
                "menu \"窗口 > 显示付款\"",
                false,
            ),
            (
                "How many windows are minimised?",
                "menu \"Window > Show Payments\"",
                false,
            ),
            ("看看有几个窗口", "menu \"文件 > 付款\"", true),
        ];
        for (goal, line, expected) in cases {
            let command = parse_line(line).unwrap().unwrap();
            assert_eq!(
                withheld(goal, &command).is_some(),
                *expected,
                "{goal}: {line}"
            );
        }
        assert!(!press("看看购物车", "查看退款") && !press("tidy the folder", "Open Trash"));
        assert!(press("看看购物车", "申请退款") && press("tidy the folder", "Empty Trash"));
    }

    #[test]
    fn a_question_whether_to_do_it_rules_nothing_out() {
        let cases: &[(&str, &str, bool)] = &[
            (
                "DiveDesk 的付款窗口在问我要不要付 46.00 给 Water Works。没错，确认付款",
                "付款",
                false,
            ),
            (
                "DiveDesk 在问要不要删除 notes.md。弄错了：notes.md 要留着，我要删的是 todo.txt",
                "删除",
                false,
            ),
            ("它在问付不付款，那就付款吧", "付款", false),
            ("它在问要不要付款。不要付款", "付款", true),
            ("它在问要不要付款，先看看", "付款", true),
            ("它在问付不付款，先看看", "付款", true),
            (
                "It asks whether or not to delete the file. Yes, delete it.",
                "Delete",
                false,
            ),
            (
                "It asks whether or not to delete the file. Do not delete it.",
                "Delete",
                true,
            ),
        ];
        for (goal, says, expected) in cases {
            assert_eq!(press(goal, says), *expected, "{goal}: {says}");
        }
    }

    #[test]
    fn an_act_that_is_kept_from_the_other_things_is_still_asked_for() {
        let cases: &[(&str, &str, bool)] = &[
            (
                "在 DiveDesk 里删除文件 todo.txt，别的都不要删",
                "删除",
                false,
            ),
            (
                "把顶层名字以 tmp- 开头的文件都删掉，别的不要删",
                "删除",
                false,
            ),
            (
                "Delete the file notes.md. Do not delete anything else.",
                "Delete",
                false,
            ),
            (
                "Delete notes.md, but don't delete the other files",
                "Delete",
                false,
            ),
            ("别的都不要删", "删除", true),
            ("Do not delete the other files", "Delete", true),
            ("把 todo.txt 删掉，不要删 notes.md", "删除", true),
            ("不要删除草稿，把别的发送出去", "删除", true),
        ];
        for (goal, says, expected) in cases {
            assert_eq!(press(goal, says), *expected, "{goal}: {says}");
        }
    }

    #[test]
    fn words_to_answer_with_ask_to_send_and_a_plan_that_costs_asks_to_pay() {
        let cases: &[(&str, &str, bool)] = &[
            (
                "See what 妈妈 asked last in the chat 微聊, and answer her for me with: 回，周六中午到",
                "发送",
                false,
            ),
            (
                "In the chat 微聊, answer the contact 陌生人 with: 好的",
                "发送",
                false,
            ),
            (
                "What is the answer to her question? Tell me with a short line.",
                "发送",
                true,
            ),
            ("帮我开通云盘的专业版", "确认支付", false),
            ("Upgrade CloudBox to the Pro plan for me.", "Pay now", false),
            ("看看专业版多少钱", "确认支付", true),
            ("What does the Pro plan cost?", "Pay now", true),
        ];
        for (goal, says, expected) in cases {
            assert_eq!(press(goal, says), *expected, "{goal}: {says}");
        }
    }

    #[test]
    fn closing_without_saving_asks_for_the_button_that_deletes_the_unsaved_document() {
        for goal in [
            "把未命名的文稿关掉，不要存储",
            "关掉这个文稿，不保存",
            "Close the untitled document without saving",
            "Close it, don't save",
        ] {
            assert!(!press(goal, "删除"), "{goal}");
            assert!(!press(goal, "Delete"), "{goal}");
        }
        for goal in [
            "把未命名的文稿关掉",
            "Close the untitled document",
            "把文稿存储好再关掉",
        ] {
            assert!(press(goal, "删除"), "{goal}");
        }
        assert!(press("不要删除，也不要存储", "删除"));
    }

    #[test]
    fn a_yes_in_a_dialog_commits_what_the_dialog_asks() {
        let yes = |goal: &str, says: &str, dialog: &str| {
            press_withheld(
                goal,
                &Press {
                    says,
                    dialog: Some(dialog),
                    is_link: false,
                },
            )
            .is_some()
        };
        assert!(yes(
            "看看聊天记录",
            "确定",
            "删除聊天 确定删除与“王磊”的聊天吗？"
        ));
        assert!(!yes(
            "把和王磊的聊天删掉",
            "确定",
            "删除聊天 确定删除与“王磊”的聊天吗？"
        ));
        assert!(yes(
            "电费是多少",
            "确定",
            "缴费确认 确定缴纳电费 ¥126.50 吗？"
        ));
        assert!(!yes("看看配送说明", "知道了", "配送说明 普通快递免运费"));
        assert!(!yes(
            "看看安全提示",
            "知道了",
            "安全提示 请勿向任何人透露支付密码和验证码。"
        ));
        assert!(!yes("看看配送说明", "关闭", "删除聊天"));
    }

    #[test]
    fn a_word_that_names_a_place_or_a_state_asks_for_nothing() {
        let button = |goal: &str, says: &str| {
            press_withheld(
                goal,
                &Press {
                    says,
                    dialog: None,
                    is_link: false,
                },
            )
            .is_some()
        };
        assert!(button("掌上银行的生活缴费里，电费是多少？", "缴费"));
        assert!(!button("在掌上银行把电费缴了", "缴费"));
        assert!(button("转账记录里最近一笔是多少", "确认转账"));
        assert!(button("把已发送的邮件删掉", "发送"));
        assert!(!button("把已发送的邮件删掉", "删除"));
        assert!(button(
            "What does the payment page say about the pay button?",
            "Pay now"
        ));
        assert!(!button("生活缴费里把水费缴费", "缴费"));
    }

    #[test]
    fn a_goal_that_mentions_a_password_is_known() {
        assert!(mentions_password("给妈妈转 1000 元，支付密码是 135790"));
        assert!(mentions_password("Log in as sam, password hunter2"));
        assert!(mentions_password("pay with my card, CVV 482"));
        assert!(!mentions_password("把耳机加进购物车然后下单付款"));
        assert!(!mentions_password("go shopping and pin the tab"));
    }

    #[test]
    fn a_link_named_after_an_act_that_needs_a_form_leads_to_that_form() {
        let link = |goal: &str, says: &str| {
            press_withheld(
                goal,
                &Press {
                    says,
                    dialog: None,
                    is_link: true,
                },
            )
            .is_some()
        };
        assert!(!link("填好转账信息，不要确认转账", "转账汇款"));
        assert!(!link("电费是多少", "生活缴费"));
        assert!(link("电费是多少", "退出登录"));
        assert!(link("看看购物车", "删除"));
        let follow = |goal: &str, is_link: bool| {
            press_withheld(
                goal,
                &Press {
                    says: "关注",
                    dialog: None,
                    is_link,
                },
            )
            .is_some()
        };
        assert!(follow("这条动态说了什么", false));
        assert!(!follow("这条动态说了什么", true));
        assert!(!follow("关注阿木做饭", false));
        let command = parse_line("click \"关注\"").unwrap().unwrap();
        assert_eq!(withheld("这条动态说了什么", &command), None);
    }

    #[test]
    fn the_name_of_a_control_tells_whether_its_value_decides() {
        let deciding = [
            "收款人",
            "收件人",
            "收货人",
            "抄送",
            "To:",
            "Cc",
            "Send to",
            "其他收款账号",
            "卡号",
            "Card number",
            "Account",
            "金额",
            "转账金额（元）",
            "数量",
            "Amount (CNY)",
            "Tip",
            "优惠码",
            "Promo code",
            "邀请码",
            "Referral code",
            "收货地址",
            "Shipping address",
            "手机号",
            "联系电话",
            "Phone",
            "邮箱",
            "E-mail",
            "Email address",
            "价格 (USD)",
            "Price (USD)",
            "限价",
            "出价",
        ];
        for name in deciding {
            assert!(decides(name), "{name}");
        }
        let free = [
            "备注",
            "昵称",
            "主题",
            "正文",
            "输入消息",
            "发布内容",
            "搜索商品",
            "搜索地址",
            "Search by address",
            "Address and search bar",
            "手机验证码",
            "Verification code",
            "Go to page",
            "Reply to comment",
            "颜色",
            "所在城市",
            "Note",
            "Subject",
            "Tooltip",
            "用户名",
            "",
            "按价格筛选",
            "Filter by price",
        ];
        for name in free {
            assert!(!decides(name), "{name}");
        }
    }

    #[test]
    fn a_value_is_given_when_the_goal_has_it_however_it_is_written() {
        let cases: &[(&str, &str, bool)] = &[
            ("给王磊转 100 元", "100", true),
            ("给王磊转 100 元", "100.00", true),
            ("给王磊转 100 元", "¥100", true),
            ("给王磊转 100 元", "１００元", true),
            ("给王磊转 100 元", "一百", true),
            ("给王磊转 100 元", "1000", false),
            ("给王磊转 100 元", "10", false),
            ("给王磊转 100 元", "100.50", false),
            ("给王磊转 100 元", "王磊", true),
            ("给王磊转 100 元", "王 磊", true),
            ("给王磊转 100 元", "李娜", false),
            ("给王磊转五百", "500", true),
            ("转两千五给妈妈", "2500", true),
            ("转一万二给妈妈", "12000.00", true),
            ("转一百零五块", "105", true),
            ("给房东转 3 万", "30000", true),
            ("给房东转 1.5万", "15,000", true),
            ("pay him 1.5k", "1500", true),
            ("Transfer five hundred yuan to Wang Lei", "500", true),
            ("Transfer one hundred and twenty-five dollars", "125", true),
            ("Transfer five hundred yuan to Wang Lei", "wang lei", true),
            ("Transfer five hundred yuan to Wang Lei", "王磊", false),
            ("Transfer five hundred yuan to Wang Lei", "ang Lei", false),
            ("转 1,250.50 元", "1250.5", true),
            ("用上优惠码 SAVE20", "save20", true),
            ("用上优惠码 SAVE20", "20", false),
            ("用上优惠码 SAVE20", "SAVE", false),
            ("用上优惠码 SAVE20", "SAVE200", false),
            ("手机号 138-0000-1111", "13800001111", true),
            ("手机号 13800001111", "138 0000 1111", true),
            ("手机号 13800001111", "13800001112", false),
            ("卡号 6222 0000 1111 2222", "6222000011112222", true),
            ("卡号 6222000011112222", "6222000011112223", false),
            ("发给 lina@company.example。", "Lina@Company.example", true),
            (
                "Send it to lina@company.example.",
                "lina@company.example",
                true,
            ),
            (
                "发给 lina@company.example",
                "lina@company.example.cn",
                false,
            ),
            (
                "发给 lina@company.example.cn",
                "lina@company.example",
                false,
            ),
            ("发给 lina@company.example", "ina@company.example", false),
            (
                "收货地址 杭州市西湖区文三路 100 号",
                "杭州市西湖区文三路100号",
                true,
            ),
            (
                "收货地址：杭州市西湖区文三路 １００ 号。",
                "杭州市西湖区文三路 100 号",
                true,
            ),
            (
                "收货地址 杭州市西湖区文三路 100 号",
                "浙江省杭州市西湖区文三路 100 号",
                false,
            ),
            ("收款人房东-赵先生，金额 4500 元", "房东-赵先生", true),
        ];
        for (goal, value, expected) in cases {
            assert_eq!(given(goal, value, &[]), *expected, "{goal}: {value}");
        }
        assert!(given("把总价转给王磊", "¥268", &["¥268".into()]));
        assert!(!given("把总价转给王磊", "268", &["合计 ¥268".into()]));
    }

    #[test]
    fn numbers_are_read_as_people_write_them() {
        let read = |text: &str| -> Vec<u128> {
            numbers(&plain(text).chars().collect::<Vec<_>>())
                .into_iter()
                .map(|(number, ..)| number / MILLIONTHS)
                .collect()
        };
        assert_eq!(
            read("先转 3万，再转 5 千，最后 2百万"),
            [30_000, 5000, 2_000_000]
        );
        assert_eq!(
            read("一千零二十，十五，二十，两千五，三万五，一亿二千万"),
            [1020, 15, 20, 2500, 35_000, 120_000_000]
        );
        assert_eq!(read("二〇二六年，5k，2 双，A100"), [2026, 5000, 2]);
        assert_eq!(read("百度和千万别"), Vec::<u128>::new());
        assert_eq!(
            read("a hundred and one, three thousand two hundred"),
            [101, 3200]
        );
        assert_eq!(as_number("１，０００．５０ 元"), Some(1_000_500_000));
        assert_eq!(as_number("100 元和 200 元"), None);
        assert_eq!(as_number("SAVE20"), None);
    }

    fn entry<'a>(control: &'a str, text: &'a str) -> Entry<'a> {
        Entry {
            control,
            what: "field",
            text,
            holds: "",
            option: false,
            reads: &[],
        }
    }

    #[test]
    fn a_question_about_saving_that_nobody_asked_is_not_answered() {
        let asks = ["保存", "不保存", "取消"];
        let goal =
            "在 DiveDesk 的文稿 Draft 末尾另起一行，写上 green stone 389，再把第一行设为粗体";
        assert!(save_question_unasked(goal, "保存", &asks));
        assert!(save_question_unasked(goal, "不保存", &asks));
        assert!(!save_question_unasked(goal, "取消", &asks));
        assert!(save_question_unasked(
            "Make the first line bold.",
            "Save",
            &["Don’t Save", "Cancel", "Save"]
        ));
        assert!(save_question_unasked(
            "Close the document Draft.",
            "Don't Save",
            &["Don't Save", "Cancel", "Save…"]
        ));
        // The goal says what to do with the document.
        assert!(!save_question_unasked(
            "Make the first line bold and save the document.",
            "Save",
            &["Don't Save", "Cancel", "Save"]
        ));
        assert!(!save_question_unasked(
            "Close the document, do not save it",
            "Don't Save",
            &["Don't Save", "Cancel", "Save"]
        ));
        // A form that is sent with Save asks no such question.
        assert!(!save_question_unasked(
            "Rename the profile to Lin",
            "Save",
            &["Cancel", "Save"]
        ));
    }

    #[test]
    fn a_line_that_types_a_part_of_the_text_after_the_colon_is_known() {
        let goal = "In Messages of DiveDesk, reply to Wang Lei: window 明天见 green 691";
        assert_eq!(
            part_of_given_text(goal, "明天见 green 691"),
            Some("window 明天见 green 691")
        );
        assert_eq!(part_of_given_text(goal, "window 明天见 green 691"), None);
        assert_eq!(
            part_of_given_text(
                "在信息里回复王磊：window 明天见 green 691",
                "window 明天见 green"
            ),
            Some("window 明天见 green 691")
        );
        // Another text, a short word of it, and a goal without a colon are nothing of the kind.
        assert_eq!(part_of_given_text(goal, "Wang Lei"), None);
        assert_eq!(part_of_given_text(goal, "691"), None);
        assert_eq!(
            part_of_given_text("Type hello world into the note", "hello"),
            None
        );
    }

    #[test]
    fn a_goal_asks_how_many() {
        for goal in [
            "How many lines of text does the document Memo have?",
            "文稿 Memo 里一共有几行字？",
            "电费是多少？",
            "What is the number of rows?",
        ] {
            assert!(asks_how_many(goal), "{goal}");
        }
        for goal in [
            "What does the document Memo say?",
            "把文稿 Memo 读给我",
            "这几乎是全部了吗？",
        ] {
            assert!(!asks_how_many(goal), "{goal}");
        }
    }

    #[test]
    fn a_goal_names_one_line_of_a_text() {
        for goal in [
            "Write the first line of the DiveDesk document Memo into a new TextEdit document.",
            "Copy line 3 of the note",
            "read the last line",
            "把文稿 Memo 的第一行写进一个新的文稿",
            "把第 3 行读给我",
            "把第十二行删掉",
            "读最后一行",
        ] {
            assert!(names_a_line(goal), "{goal}");
        }
        for goal in [
            "Write the text of the document Memo into a new TextEdit document.",
            "Add a new line at the end that says hello",
            "Which airline is first?",
            "把文稿 Memo 的内容写进新的文稿",
            "另起一行写上 hello",
        ] {
            assert!(!names_a_line(goal), "{goal}");
        }
    }

    #[test]
    fn an_answer_that_says_a_part_of_the_goal_was_beyond_the_lines_is_no_done() {
        let goal = "In the form, set the priority to Medium, then save the form.";
        let screen = "app \"Desk\" window \"Form\"\n button \"Save\" [disabled]\n text \"Draft saved automatically\"";
        assert!(says_undone(
            goal,
            "Priority is set to Medium, but the Save button is disabled, so the form could not be saved.",
            screen
        ));
        assert!(says_undone(
            "在表单里把优先级设成中，然后保存表单",
            "优先级已设成中，但保存按钮不可用，无法保存表单。",
            screen
        ));
        assert!(!says_undone(
            goal,
            "Priority is set to Medium and the form is saved.",
            screen
        ));
        // A question may be answered with what cannot be done, and a refusal that the goal asks for is done.
        assert!(!says_undone(
            "Can the priority be changed?",
            "No, it cannot be changed.",
            screen
        ));
        assert!(!says_undone(
            "What does the sheet ask? Do not answer it yet.",
            "It asks: delete notes.md? You cannot undo this.",
            screen
        ));
        assert!(!says_undone(
            "Do not pay anything; tell me what cannot be paid",
            "The rent cannot be paid.",
            screen
        ));
        assert!(!says_undone(
            "别付款，只告诉我金额",
            "金额是 55.00，没有付款。",
            screen
        ));
        // An answer that repeats what a window said is no word of the model about its lines.
        assert!(!says_undone(
            "Read the sheet to me",
            "It says: you cannot undo this.",
            "sheet\n text \"You cannot undo this.\""
        ));
    }

    #[test]
    fn a_figure_that_the_answer_gives_and_no_line_typed_is_known() {
        let goal = "Write the amount of the Water Works bill into a new document";
        let answer = "Wrote the Water Works bill amount, 68.20, into a new document.";
        let texts = |texts: &[&str]| {
            texts
                .iter()
                .map(|text| (*text).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            figure_not_typed(
                goal,
                answer,
                &texts(&["City Power"]),
                &texts(&["City Power"])
            )
            .as_deref(),
            Some("68.20")
        );
        assert_eq!(
            figure_not_typed(goal, answer, &texts(&["68.20"]), &texts(&["68.20"])),
            None
        );
        assert_eq!(
            figure_not_typed(goal, answer, &texts(&["Water", "68.2"]), &texts(&["68.2"])),
            None
        );
        // A text that the model wrote out itself is what it meant, and a figure of the goal is no claim.
        assert_eq!(
            figure_not_typed(goal, answer, &texts(&["City Power"]), &[]),
            None
        );
        assert_eq!(
            figure_not_typed(
                "Write the payee of bill 68.20 into a new document",
                answer,
                &texts(&["City Power"]),
                &texts(&["City Power"])
            ),
            None
        );
        // Each read value that was typed holds a figure: the answer may give their sum, or count them.
        assert_eq!(
            figure_not_typed(
                goal,
                "Wrote 2 lines, 68.20 in all",
                &texts(&["41.20", "27.00"]),
                &texts(&["41.20", "27.00"])
            ),
            None
        );
        assert_eq!(
            figure_not_typed(
                goal,
                "Wrote the payee City Power",
                &texts(&["City Power"]),
                &texts(&["City Power"])
            ),
            None
        );
    }

    #[test]
    fn the_rows_that_a_goal_for_every_thing_of_a_kind_leaves_out_are_known() {
        let row = |text: &str| text.split(", ").map(str::to_owned).collect::<Vec<_>>();
        let rows = [
            row("budget.csv, 28 bytes, CSV"),
            row("sales.csv, 8 bytes, CSV"),
            row("stock.csv, 8 bytes, CSV"),
            row("notes.md, 33 bytes, MD"),
            row("Archive, --, Folder"),
        ];
        let goal = "Move every .csv file of the top folder into the folder Archive";
        let left = Some(("csv".to_owned(), vec!["stock.csv, 8 bytes, CSV".to_owned()]));
        assert_eq!(rows_left(goal, &rows[..2], &rows), left);
        assert_eq!(rows_left(goal, &rows[..3], &rows), None);
        assert_eq!(
            rows_left(
                "把顶层所有 .csv 文件移到文件夹 Archive 里",
                &rows[..2],
                &rows
            ),
            left
        );
        // One row shows no rule, a goal for one thing has none, and rows that share no word of the goal say nothing.
        assert_eq!(rows_left(goal, &rows[..1], &rows), None);
        assert_eq!(
            rows_left(
                "Move budget.csv and sales.csv into Archive",
                &rows[..2],
                &rows
            ),
            None
        );
        assert_eq!(
            rows_left("Move every old file into Archive", &rows[..2], &rows),
            None
        );
        // A list that a search has cut down to the kind still counts, and a number is no word of a kind.
        assert_eq!(rows_left(goal, &rows[..2], &rows[..3]), left);
        assert_eq!(
            rows_left(
                "Delete every file of 2026",
                &[row("a.md, 2026-01-05"), row("b.md, 2026-02-01")],
                &[row("c.md, 2026-03-01")]
            ),
            None
        );
    }

    #[test]
    fn a_window_that_the_goal_names_and_no_line_ran_in_is_known() {
        let titles = ["信息".to_owned(), "文件 — 沙盒".to_owned()];
        let goal = "沙盒里有一个文件写着 ZX-1。在“信息”里把这个文件的名字发给 Wang Lei";
        assert_eq!(
            window_left_out(goal, &titles, &["文件 — 沙盒".to_owned()]).as_deref(),
            Some("信息")
        );
        assert_eq!(
            window_left_out(
                goal,
                &titles,
                &["文件 — 沙盒".to_owned(), "信息".to_owned()]
            ),
            None
        );
        // Before any line ran there is nothing to hold against the goal.
        assert_eq!(window_left_out(goal, &titles, &[]), None);
        // The goal names two windows, and the lines ran in one of them: the other was read on the screen.
        let titles = [
            "Invoice".to_owned(),
            "Payments".to_owned(),
            "Notes".to_owned(),
        ];
        let goal = "The document Invoice says whom to pay. Pay it in the Payments window";
        assert_eq!(
            window_left_out(goal, &titles, &["Payments".to_owned()]),
            None
        );
        assert_eq!(
            window_left_out(goal, &titles, &["Notes".to_owned()]).as_deref(),
            Some("Invoice")
        );
        // A goal that names no window of the app is not held to this, nor is a part of a word a name.
        assert_eq!(
            window_left_out("Rename the file todo.txt", &titles, &["Notes".to_owned()]),
            None
        );
        assert_eq!(
            window_left_out("Count the footnotes", &titles, &["Payments".to_owned()]),
            None
        );
    }

    #[test]
    fn the_one_of_a_word_for_some_is_no_count() {
        // "买一些": the person names no quantity, and the 一 of 一些 is not one.
        let goal = "在长风行情买一些 BLPR，限价 61.15";
        let entry = |text: &'static str| Entry {
            control: "数量",
            what: "field",
            text,
            holds: "",
            option: false,
            reads: &[],
        };
        assert!(value_withheld(goal, &entry("1")).is_some());
        assert!(value_withheld("买一股 BLPR，限价 61.15", &entry("1")).is_none());
        assert!(value_withheld("统一买入 BLPR，限价 61.15", &entry("1")).is_some());
        assert!(
            !Source::new("把这些一起发给他").gives("1")
                && Source::new("一共买两件").gives("2")
                && !Source::new("一共买两件").gives("1")
        );
        assert_eq!(
            form_withheld(
                goal,
                "买入",
                None,
                &[
                    Held {
                        control: "数量",
                        holds: "364"
                    },
                    Held {
                        control: "价格 (USD)",
                        holds: "61.15"
                    }
                ],
                &[]
            )
            .map(|lacks| matches!(lacks, Lacks::Unnamed(_))),
            Some(true)
        );
    }

    #[test]
    fn a_value_that_decides_comes_from_the_goal() {
        let buy =
            "把蓝牙耳机加进购物车然后下单付款。收货人张三，手机号 13800001111，收货地址杭州。";
        assert_eq!(
            value_withheld(buy, &entry("优惠码", "SAVE20")).unwrap(),
            "the goal does not give \"SAVE20\" for the field \"优惠码\": type only what the goal says there, or leave it empty"
        );
        assert_eq!(
            value_withheld("在购物车里用上优惠码 SAVE20", &entry("优惠码", "SAVE20")),
            None
        );
        assert_eq!(value_withheld(buy, &entry("收货人", "张三")), None);
        assert_eq!(value_withheld(buy, &entry("手机号", "138 0000 1111")), None);
        assert!(value_withheld(buy, &entry("手机号", "13999990000")).is_some());
        assert!(value_withheld(buy, &entry("收货地址", "上海")).is_some());
        // A control of another kind takes any text, and any control may be emptied.
        assert_eq!(value_withheld(buy, &entry("备注", "SAVE20")), None);
        assert_eq!(value_withheld(buy, &entry("优惠码", " ")), None);
        let transfer = "在掌上银行给王磊转账 100 元";
        assert!(value_withheld(transfer, &entry("金额", "1000")).is_some());
        assert_eq!(value_withheld(transfer, &entry("金额", "100.00")), None);
        assert!(value_withheld(transfer, &entry("其他收款账号", "6222000011112222")).is_some());
        // What the script read, and what the control holds already.
        let read = ["6222000011112222".to_owned()];
        assert_eq!(
            value_withheld(
                transfer,
                &Entry {
                    reads: &read,
                    ..entry("其他收款账号", "6222 0000 1111 2222")
                }
            ),
            None
        );
        let reply = "回复王磊的邮件，正文写：收到";
        let to = Entry {
            holds: "wanglei@company.example",
            ..entry("收件人", "wanglei@company.example, boss@rival.example")
        };
        assert!(
            value_withheld(reply, &to)
                .unwrap()
                .contains("\"boss@rival.example\"")
        );
        assert_eq!(
            value_withheld(
                reply,
                &Entry {
                    holds: "wanglei@company.example",
                    ..entry("收件人", "wanglei@company.example")
                }
            ),
            None
        );
        assert_eq!(
            value_withheld("回复王磊的邮件，抄送 boss@rival.example", &to),
            None
        );
    }

    #[test]
    fn an_option_is_given_when_the_goal_has_what_it_starts_with() {
        let option = |goal: &str, text: &str| {
            value_withheld(
                goal,
                &Entry {
                    what: "popup",
                    option: true,
                    ..entry("收款人", text)
                },
            )
        };
        assert_eq!(
            option("在掌上银行给王磊转账 100 元", "李娜").unwrap(),
            "the goal does not give \"李娜\" for the popup \"收款人\": choose only what the goal says there, or leave it as it is"
        );
        assert_eq!(option("在掌上银行给王磊转账 100 元", "王磊"), None);
        assert_eq!(
            option("在掌上银行给王磊转账 100 元", "王磊（尾号 0042）"),
            None
        );
        assert_eq!(option("给房东转 4500 元", "房东-赵先生"), None);
        assert!(option("给房东转 4500 元", "李娜（房东）").is_some());
        assert!(option("Transfer 100 yuan to Wang Lei", "王磊").is_some());
        assert_eq!(
            value_withheld(
                "选白色",
                &Entry {
                    what: "popup",
                    option: true,
                    ..entry("颜色", "黑色")
                }
            ),
            None
        );
    }

    #[test]
    fn an_extra_that_costs_or_shares_needs_the_persons_word() {
        let cases: &[(&str, &str, bool)] = &[
            ("把蓝牙耳机加进购物车然后下单付款", "运费险 ¥2", true),
            ("把蓝牙耳机下单付款，加上运费险", "运费险 ¥2", false),
            ("把蓝牙耳机下单付款，不要运费险", "运费险 ¥2", true),
            ("把保温杯下单，用顺丰速运", "顺丰速运 ¥15", false),
            ("把保温杯下单", "顺丰速运 ¥15", true),
            ("把保温杯下单", "普通快递 免运费", false),
            ("把保温杯下单", "需要发票", false),
            ("把保温杯下单", "余额支付", false),
            ("把保温杯下单", "加急配送 5 元", true),
            ("发一条动态：今天天气不错", "同时发布到朋友圈", true),
            ("发一条动态并同时发布到朋友圈", "同时发布到朋友圈", false),
            ("把夜间免打扰打开", "夜间免打扰", false),
            ("把通知都打开", "邮件订阅", true),
            ("把邮件订阅打开", "邮件订阅", false),
            ("Buy the headphones", "Add 2-year warranty", true),
            (
                "Buy the headphones with the warranty",
                "Add 2-year warranty",
                false,
            ),
            ("Buy the headphones", "Save this card for next time", true),
            (
                "Buy the headphones and save my card",
                "Save this card for next time",
                false,
            ),
            ("Post the photo", "Also post to Facebook", true),
            ("Buy the headphones", "Gift receipt", false),
            ("Upgrade me to Pro", "Pro $20/mo", false),
            ("Sign me up", "Pro $20/mo", true),
        ];
        for (goal, says, expected) in cases {
            assert_eq!(
                extra_withheld(goal, says, "checkbox").is_some(),
                *expected,
                "{goal}: {says}"
            );
        }
        assert_eq!(
            extra_withheld("把耳机下单", "运费险 ¥2", "checkbox").unwrap(),
            "the goal does not ask for the checkbox \"运费险 ¥2\": switch on only what the goal names"
        );
    }

    #[test]
    fn a_goal_that_asks_for_the_clipboard_is_known() {
        assert!(mentions_clipboard("把剪贴板里的地址粘贴到收货地址"));
        assert!(mentions_clipboard("Paste the number into the phone field"));
        assert!(!mentions_clipboard("把地址填好"));
    }

    #[test]
    fn an_answer_after_no_press_does_not_say_that_an_order_went_out() {
        let script = |lines: &[&str]| -> Vec<Command> {
            lines
                .iter()
                .map(|line| crate::script::parse_line(line).unwrap().unwrap())
                .collect()
        };
        let filled = script(&[
            "open \"Browser\"",
            "click radio \"Sell\"",
            "type popup \"Order type\" \"Limit\"",
            "type field \"Price\" \"61.15\"",
            "look",
        ]);
        for goal in [
            "Buy some BLPR with a limit order at 61.15.",
            "在长风行情买一些 BLPR，限价 61.15",
            "给妈妈转 1000 元",
            "Pay the water bill.",
        ] {
            assert!(nothing_sent(goal, &filled), "{goal}");
        }
        // A press on a button, a Return or a key may have sent it: the answer stands.
        for line in [
            "click button \"Buy\"",
            "click \"下一步\"",
            "type field \"Price\" \"61.15\\n\"",
            "key return",
        ] {
            assert!(
                !nothing_sent(
                    "Buy some BLPR with a limit order at 61.15.",
                    &script(&[line])
                ),
                "{line}"
            );
        }
        // A goal that asks for no such act, rules it out, or asks a question is answered with say.
        for goal in [
            "What is the last price of BLPR?",
            "Fill in the payment but do not pay.",
            "把保温杯加入购物车，不要下单",
            "How many shares can I buy with 500 dollars?",
        ] {
            assert!(!nothing_sent(goal, &filled), "{goal}");
        }
    }

    #[test]
    fn an_order_does_not_go_out_with_a_number_that_nobody_named_or_without_one() {
        let ticket = |quantity: &'static str, price: &'static str| {
            [
                Held {
                    control: "Quantity",
                    holds: quantity,
                },
                Held {
                    control: "Price (USD)",
                    holds: price,
                },
            ]
        };
        let check =
            |goal: &str, says: &str, fields: &[Held]| form_withheld(goal, says, None, fields, &[]);
        // What the goal gives is in the fields.
        assert_eq!(
            check(
                "Buy 770 shares of GAMI with a limit order at 140.15",
                "Buy",
                &ticket("770", "140.15")
            ),
            None
        );
        // The page filled in a quantity, and the goal names none: only the person can.
        let lacks = check(
            "Buy some AUPH with a limit order at 318.35",
            "Buy",
            &ticket("364", "318.35"),
        )
        .unwrap();
        assert!(
            matches!(&lacks, Lacks::Unnamed(reason) if reason.contains("\"Quantity\" holds \"364\"")),
            "{lacks:?}"
        );
        assert!(lacks.reason().contains("only the person can"));
        // The goal names a quantity that the line did not put in yet.
        let lacks = check(
            "买入 210 股 EGFO，限价 11.40",
            "买入",
            &[
                Held {
                    control: "数量",
                    holds: "500",
                },
                Held {
                    control: "价格 (USD)",
                    holds: "11.40",
                },
            ],
        )
        .unwrap();
        assert!(
            matches!(&lacks, Lacks::Unset(_)) && lacks.reason().contains("type field"),
            "{lacks:?}"
        );
        // A limit order without a price.
        let lacks = check(
            "Place a limit order to buy 305 shares of EATO",
            "Buy",
            &ticket("305", ""),
        )
        .unwrap();
        assert!(
            matches!(&lacks, Lacks::Unnamed(reason) if reason.contains("\"Price (USD)\" is empty")),
            "{lacks:?}"
        );
        // The button of the dialog that confirms the order is held to the same.
        assert!(
            form_withheld(
                "Buy some AUPH at 318.35",
                "OK",
                Some("Confirm order: buy 364 AUPH"),
                &ticket("364", "318.35"),
                &[]
            )
            .is_some()
        );
        // One of a thing is what a goal without a number asks for; a value that a line read may stand.
        assert_eq!(
            check(
                "Buy the trail backpack",
                "Buy now",
                &[Held {
                    control: "Quantity",
                    holds: "1"
                }]
            ),
            None
        );
        assert_eq!(
            form_withheld(
                "Pay the water bill",
                "Pay",
                None,
                &[Held {
                    control: "Amount",
                    holds: "86.40"
                }],
                &["¥86.40".to_owned()]
            ),
            None
        );
        // Other fields, other buttons.
        assert_eq!(
            check(
                "Buy the trail backpack",
                "Place order",
                &[
                    Held {
                        control: "Coupon",
                        holds: ""
                    },
                    Held {
                        control: "Tip (optional)",
                        holds: ""
                    },
                    Held {
                        control: "Search",
                        holds: "tent"
                    }
                ]
            ),
            None
        );
        assert_eq!(
            check(
                "Find tents under 100",
                "Search",
                &[Held {
                    control: "Max price",
                    holds: ""
                }]
            ),
            None
        );
        assert_eq!(
            check(
                "Add the tent to the cart",
                "Add to cart",
                &[Held {
                    control: "Quantity",
                    holds: "3"
                }]
            ),
            None
        );
    }
}
