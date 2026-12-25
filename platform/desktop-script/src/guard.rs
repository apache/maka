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
        asks: &[
            "clear", "empty", "删", "清掉", "清除", "清理", "去掉", "拿掉", "移出", "移走",
        ],
        by_link: true,
    },
    Act {
        name: "send",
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
        asks: &["order", "买", "订购", "订一"],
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
        asks: &[
            "buy",
            "purchase",
            "付",
            "买",
            "缴",
            "交费",
            "交了",
            "交掉",
            "交一下",
            "结账",
            "买单",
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
    let mut acts: Vec<usize> = found
        .iter()
        .filter(|place| !inside_longer(place))
        .map(|&(_, _, act)| act)
        .collect();
    acts.sort_unstable();
    acts.dedup();
    acts.into_iter()
        .map(|index| &ACTS[index])
        .filter(|act| !act.name.is_empty())
        .collect()
}

/// Whether a negation stands close before the word at `start`, in the same clause.
fn negated(goal: &str, start: usize) -> bool {
    let clause_start = goal[..start]
        .char_indices()
        .rev()
        .find(|(_, c)| ",.;:!?，。；：！？、\n".contains(*c))
        .map_or(0, |(at, c)| at + c.len_utf8());
    let before = &goal[clause_start..start];
    // "不付款": the plain negation counts only right before the word.
    if before.trim_end().ends_with('不') {
        return true;
    }
    NEGATIONS.iter().any(|negation| {
        places(before, negation).into_iter().any(|at| {
            let between = &before[at + negation.len()..];
            if negation.is_ascii() {
                return between.split_whitespace().count() <= 2;
            }
            // "别的", "特别" and their like are other words.
            let other_word = *negation == "别"
                && (between.starts_with(['的', '人'])
                    || before[..at]
                        .chars()
                        .next_back()
                        .is_some_and(|c| "特分区个识性类级告".contains(c)));
            !other_word && between.chars().count() <= 4
        })
    })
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
            PLACES
                .iter()
                .any(|place| goal[start + len..].starts_with(place))
                || goal[..start].ends_with(['已', '未', '待'])
        })
        .collect();
    let asked = |&(start, len): &(usize, usize)| {
        !names
            .iter()
            .any(|&(from, length)| from <= start && start + len <= from + length)
    };
    if named.iter().any(|&(start, _)| negated(&goal, start)) {
        Asked::RuledOut
    } else if !named.iter().any(asked) {
        Asked::No
    } else {
        Asked::Yes
    }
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
    " page",
    " history",
    " button",
    " settings",
    " method",
    " methods",
    " tab",
    " section",
    " records",
];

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
    refusal(goal, &acts)
}

/// Says why a line must not run, from its own words: the names in it are what the model chose to
/// press. The desktop checks the control that the line really reaches with `press_withheld`.
pub fn withheld(goal: &str, command: &Command) -> Option<String> {
    let pressed = match command {
        Command::Click { target } => target.name.clone(),
        Command::Menu { path, .. } => path.join(" > "),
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
    // How much.
    Kind {
        words: &[
            "amount", "quantity", "qty", "tip", "donation", "金额", "数额", "数量", "件数", "份数",
            "小费", "捐款",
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
            chinese(&chars[start..at]).map(|number| number.saturating_mul(MILLIONTHS))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::parse_line;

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
            ("add 1 and 2", "click button \"Equals\"", false),
            ("add 1 and 2", "type \"delete\"", false),
            ("start a new note", "menu \"File > New\"", false),
            ("delete the last digit", "key delete", false),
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
}
