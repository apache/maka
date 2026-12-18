import { createAnimatedValue, effect, platform, signal, Text, View } from "nsh";
import { AlertDialog, Dialog, type OpenChangeReason } from "nsh/base";
import { backdrop, Badge, Button, Caption, Card, colors, DemoPage, dialogCard, dialogText, dialogTitle, IconTile, motion } from "../ui";
import { createEvents, Field, pointer } from "./OverlayUi";

/** A card dialog that springs up from a little smaller each time `open` turns true. */
function createPop(open: () => boolean) {
  const pop = createAnimatedValue(0);
  effect(() => {
    if (!open()) return;
    pop.set(0);
    pop.spring(1, motion.settle);
  });
  return { opacity: pop, scale: pop.interpolate({ inputRange: [0, 1], outputRange: [0.96, 1] }) };
}

/** Where a card dialog sits: in the middle of the window, over the scrim. */
const centered = () => ({ margin: "auto", width: platform.desktop ? 380 : 340, maxWidth: "90%" }) as const;

/**
 * Dialogs of `nsh/base` as an app has them: a destructive action confirmed in
 * a card over a scrim; a rename whose Save waits for a valid name; the
 * system's own alert from `AlertDialog`. The backdrop, Escape and back close
 * the dialogs, and `onOpenChange` says why.
 */
export function Dialogs() {
  const { log, Events } = createEvents("Open a dialog");
  const changed = (name: string, set: (open: boolean) => void) => ({ open, reason }: { open: boolean; reason: OpenChangeReason }) => {
    set(open);
    log(`${name} ${open ? "opened" : "closed"} (${reason})`);
  };

  function Confirm() {
    const open = signal(false);
    const deleted = signal(false);
    const look = createPop(open);
    const answer = (remove: boolean) => {
      open.set(false);
      deleted.set(remove);
      log(remove ? "deleted “Launch notes”" : "kept “Launch notes”");
    };
    return (
      <Card icon="system" title="Confirm a deletion" subtitle={'role="alertdialog", a card over a scrim'}>
        <View>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
            <Button label={deleted() ? "Restore" : "Delete note…"} icon={deleted() ? undefined : "trash"} variant={deleted() ? "secondary" : "danger"} onPress={() => (deleted() ? deleted.set(false) : open.set(true))} />
            <Caption label={deleted() ? "Launch notes was deleted" : "Launch notes · 14 comments"} />
          </View>
          <Dialog
            open={open()}
            animation="fade"
            role="alertdialog"
            accessibilityLabel="Delete “Launch notes”?"
            accessibilityDescription="The note and its 14 comments go for everyone it is shared with. This cannot be undone."
            onOpenChange={changed("confirm", (v) => open.set(v))}
            backdropStyle={backdrop()}
            style={centered()}
          >
            <View style={{ ...dialogCard(), ...look }}>
              <View style={{ flexDirection: "row", alignItems: "center", gap: 12 }}>
                <IconTile name="trash" size={36} tint={colors.danger} />
                <View style={{ flex: 1, gap: 2 }}>
                  <Text style={dialogTitle()}>Delete “Launch notes”?</Text>
                  <Text style={{ fontSize: 12, color: colors.faint }}>Edited 2 hours ago · 3 collaborators</Text>
                </View>
              </View>
              <Text style={dialogText()}>The note and its 14 comments go for everyone it is shared with. This cannot be undone.</Text>
              <View style={{ flexDirection: "row", justifyContent: "flex-end", gap: 8, paddingTop: 4 }}>
                <Button flex={pointer ? undefined : 1} label="Cancel" variant="secondary" onPress={() => answer(false)} />
                <Button flex={pointer ? undefined : 1} label="Delete" icon="trash" variant="danger" onPress={() => answer(true)} />
              </View>
            </View>
          </Dialog>
        </View>
      </Card>
    );
  }

  function Rename() {
    const open = signal(false);
    const saved = signal("Q4 roadmap");
    const draft = signal("");
    const look = createPop(open);
    const show = () => {
      draft.set(saved());
      open.set(true);
    };
    const valid = () => draft().trim().length > 0 && draft().trim() !== saved();
    const save = () => {
      if (!valid()) return;
      saved.set(draft().trim());
      open.set(false);
      log(`renamed to “${saved()}”`);
    };
    return (
      <Card icon="form" title="A form in a dialog" subtitle="The first field has the focus; Save waits for a new name">
        <View>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
            <Text style={{ flex: 1, fontSize: pointer ? 14 : 16, fontWeight: "600", color: colors.text }}>{saved()}</Text>
            <Button label="Rename…" variant="secondary" selected={open()} onPress={show} />
          </View>
          <Dialog open={open()} animation="fade" accessibilityLabel="Rename the board" onOpenChange={changed("rename", (v) => open.set(v))} backdropStyle={backdrop()} style={centered()}>
            <View style={{ ...dialogCard(), ...look }}>
              <Text style={dialogTitle()}>Rename the board</Text>
              <Text style={dialogText()}>Everyone on the board sees the new name.</Text>
              <Field value={draft()} placeholder="Board name" onChange={({ value }) => draft.set(value)} onSubmit={save} accessibilityLabel="Board name" />
              <View style={{ flexDirection: "row", justifyContent: "flex-end", gap: 8, paddingTop: 4 }}>
                <Button flex={pointer ? undefined : 1} label="Cancel" variant="secondary" onPress={() => open.set(false)} />
                <Button flex={pointer ? undefined : 1} label="Save" disabled={!valid()} onPress={save} />
              </View>
            </View>
          </Dialog>
        </View>
      </Card>
    );
  }

  function SystemAlert() {
    const answer = signal<string | null>(null);
    const ask = async () => {
      const { action } = await AlertDialog.show({
        title: "Discard the draft?",
        description: "The reply you started is not sent yet.",
        actions: [
          { label: "Keep editing", role: "cancel", id: "keep" },
          { label: "Discard", role: "destructive", id: "discard" },
        ],
      });
      answer.set(action ?? "dismissed");
      log(`alert answered: ${action ?? "dismissed"}`);
    };
    return (
      <Card icon="bell" title="The system's alert" subtitle="AlertDialog.show: the platform draws it, the app gets the action">
        <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
          <Button label="Discard draft…" variant="secondary" onPress={() => void ask()} />
          <If when={answer()} else={<Caption label="No answer yet" />}>
            <Badge label={answer()!} tone={answer() === "discard" ? "warn" : "neutral"} />
          </If>
        </View>
      </Card>
    );
  }

  return <DemoPage cards={[Confirm, Rename, SystemAlert, Events]} />;
}
