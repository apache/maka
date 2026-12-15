---
title: AlertDialog
description: AlertDialog：平台自己的警告框或操作表，在原生侧显示，并以用户选择的操作作为结果。
group: base
demo: el-alert-dialog
---

# AlertDialog

`AlertDialog` 显示平台自己的警告框或操作表：在 iOS 和 Mac Catalyst 上是 `UIAlertController`，在 Android 上是 `AlertDialog`（操作表为列表对话框），在其他平台上是平台对话框风格的警告框。`AlertDialog.show`（Rust 中为 `alert_dialog()` 的 `.show()`）返回一个 promise（在 Rust 中是 future），结果是 `{ action }`：用户所选操作的 `id`。所有文字都来自应用，所以警告框说的是你的应用要说的话，用的是它的语言。

```tsx tabs
import { mount, signal, Text, View } from "nsh";
import { AlertDialog, Button } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const answer = signal("–");
  const confirm = async () => {
    const { action } = await AlertDialog.show({
      title: "Delete the photo?",
      description: "This cannot be undone.",
      actions: [
        { label: "Cancel", role: "cancel", id: "cancel" },
        { label: "Delete", role: "destructive", id: "delete" },
      ],
    });
    answer.set(action === "delete" ? "deleted" : "kept");
  };
  return (
    <View style={{ flex: 1, padding: 16, paddingTop: 48, gap: 12 }}>
      <Button onPress={confirm} class="rounded-lg bg-red-600 px-4 py-3 active:bg-red-700">
        <Text class="text-center font-semibold text-white">Delete…</Text>
      </Button>
      <Text>{answer()}</Text>
    </View>
  );
}

mount(() => (
  <Window id="main">
    <App />
  </Window>
));
```

```rust tabs
use nsh_base::{alert_dialog, button};
use nsh_core::prelude::*;

fn app() -> impl IntoElement {
    let answer = signal(SharedString::from("–"));
    let confirm = move || {
        spawn(async move {
            let choice = alert_dialog()
                .title("Delete the photo?")
                .description("This cannot be undone.")
                .cancel("cancel", "Cancel")
                .destructive("delete", "Delete")
                .show()
                .await;
            let deleted = matches!(choice, Ok(r) if r.action.as_deref() == Some("delete"));
            answer.set(if deleted { "deleted" } else { "kept" }.into());
        });
    };
    view()
        .flex_1()
        .p_4()
        .pt(px(48.0))
        .gap_3()
        .child(
            button()
                .on_press(confirm)
                .rounded_lg()
                .bg(rgb(0xdc2626))
                .px_4()
                .py_3()
                .child(text("Delete…").text_color(white()).font_weight(FontWeight::SEMIBOLD)),
        )
        .child(text(answer))
}
```

需要自己设计外观的对话框（卡片、sheet、全屏流程），使用 [Dialog](./dialog.md)。

<a id="alertdialogshow"></a>

## AlertDialog.show

```ts
AlertDialog.show(options: AlertDialogOptions): Promise<AlertDialogResult>
```

```rust
alert_dialog().title(..).description(..).action(..).cancel(..).destructive(..).show()
    -> impl Future<Output = Result<AlertDialogResult, String>>
```

结果是 `{ action }`（`AlertDialogResult`）：所选操作的 `id`，对话框未经操作关闭时为 `null`（`None`）：在 `closeOnBackdropPress` 和 `closeOnEscape` 允许时，点按对话框外部、Escape 或返回键。没有任何操作时 promise 以 `TypeError` 拒绝（在 Rust 中是一个 `Err`）。在 Rust 中，`nsh_base::alert_dialog()` 用一个方法设置一个选项或添加一个操作，操作按添加的顺序显示，`.show()` 显示对话框；在任务（`spawn`）中 await 它的结果。

<a id="action-sheets"></a>

## 操作表

操作表使用相同的选项，呈现方式为 `"actionSheet"`：

```tsx tabs
const { action } = await AlertDialog.show({
  title: "Share the photo",
  presentation: "actionSheet",
  actions: [
    { label: "Copy link", id: "copy" },
    { label: "Save", id: "save" },
    { label: "Delete", role: "destructive", id: "delete" },
    { label: "Cancel", role: "cancel", id: "cancel" },
  ],
});
```

```rust tabs
use nsh_base::alert_dialog;
use nsh_core::prelude::*;

fn share() {
    spawn(async move {
        let choice = alert_dialog()
            .title("Share the photo")
            .action_sheet()
            .action("copy", "Copy link")
            .action("save", "Save")
            .destructive("delete", "Delete")
            .cancel("cancel", "Cancel")
            .show()
            .await;
        match choice.ok().and_then(|r| r.action).as_deref() {
            Some("copy") => { /* … */ }
            Some("save") => { /* … */ }
            Some("delete") => { /* … */ }
            _ => {} // "cancel", or closed without an action.
        }
    });
}
```

<a id="alertdialogoptions"></a>

## AlertDialogOptions

| 字段 | Rust | 类型 | 默认值 | 说明 |
|---|---|---|---|---|
| `title` | `.title(..)` | `string \| null` | 无 | 位于描述上方。 |
| `description` | `.description(..)` | `string \| null` | 无 | 位于标题下方。 |
| `actions` | `.action(..)`、`.cancel(..)`、`.destructive(..)`，每个操作一次 | `AlertDialogAction[]` | 必填 | 操作，按顺序排列（至少一个；Android 警告框最多三个）。 |
| `presentation` | `.action_sheet()` | `"alert" \| "actionSheet"` | `"alert"` | 居中的警告框，或从底部弹出的操作表（Android 上为列表对话框）。 |
| `closeOnEscape` | `.close_on_escape(..)` | `boolean \| null` | 警告框为 `false`，操作表为 `true` | Escape 和 Android 返回键不经操作关闭它。 |
| `closeOnBackdropPress` | `.close_on_backdrop_press(..)` | `boolean \| null` | 警告框为 `false`，操作表为 `true` | 点按它外部不经操作关闭它。 |

<a id="alertdialogresult"></a>

## AlertDialogResult

| 字段 | Rust | 类型 | 说明 |
|---|---|---|---|
| `action` | `action` | `string \| null`（`Option<SharedString>`） | 所选操作的 `id`，对话框未经操作关闭时为 `null`。 |

<a id="alertdialogaction"></a>

## AlertDialogAction

| 字段 | Rust | 类型 | 默认值 | 说明 |
|---|---|---|---|---|
| `id` | 方法的第一个参数 | `string` | 必填 | 选择它时 `show` 以 `action` 报告的值：应用给它起的名字，无论标签是哪种语言都不变。 |
| `label` | 方法的第二个参数 | `string` | 必填 | 它显示的文字。 |
| `role` | `.action(..)`、`.cancel(..)`、`.destructive(..)` | `"default" \| "cancel" \| "destructive"` | `"default"` | 它的含义：平台按角色放置和绘制它（在 iOS 上破坏性操作显示为红色）。 |

> [!TIP]
> 因为主线程从不等待 JS 或 Rust，对话框在原生侧显示和应答，结果到达时你的代码继续执行。你可以在任何事件处理函数中 await 一个警告对话框，比如用 [`popOnBack`](./nav-stack.md#leaving-a-page) 确认离开页面。

<a id="platform-notes"></a>

## 平台说明

- **iOS**：由 `UIAlertController` 布局操作。角色为 `"cancel"` 的操作放在 iOS 放置取消操作的位置，操作表把它单独显示在底部。在 iPad 和 Mac Catalyst 上，操作表是一个弹出框，带一个无标题的取消操作：点按外部会关闭它，`action` 为 `null`。
- **Android**：`AlertDialog` 最多显示三个操作，按位置对应：最后一个操作是确定按钮，它前面的是否定按钮，再前面的是中性按钮。用遥控器、方向键或键盘时，焦点从最后一个 `"default"` 操作开始，没有时从 `"cancel"` 操作开始，而不是从确定按钮开始。带文本框的警告框从文本框开始。操作表是对话框中的操作列表，`"cancel"` 操作是列表下方的按钮；点按外部或返回键也会关闭它（此时 `action` 为 `null`）。列表对话框显示 `title`，下面是 `description`；没有标题时只显示 `description`。
- **macOS**：`NSAlert`，是用户所在窗口上的表单。该窗口不可见时（如托盘应用隐藏的主窗口、应用被隐藏、窗口最小化或不在任何屏幕上），警告框单独显示在所有窗口最前面，在得到回答之前接收应用的输入，应用本身照常运行。Escape 选择 `"cancel"` 操作。见 [macOS](../docs/macos.md)。
- **Windows、Linux、GPUI 和 Web**：NSH 以平台的对话框风格绘制警告框或操作表。
