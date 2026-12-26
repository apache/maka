import { type JSX, platform, signal, Text, View } from "nsh";
import { Accordion, AccordionHeader, AccordionItem, AccordionPanel, AccordionTrigger, Radio, RadioGroup, Switch } from "nsh/base";
import { Badge, Button, Card, colors, controlSize, DemoPage, finish, Icon, insetSurface, listRow, RadioRing, ROW_BLEED, RowLabel, Segmented, switchLook, DisclosureChevron, disclosurePanel, disclosureTriggerLook, LastEvent } from "../ui";

// `nsh/base`'s `Accordion` owns which triggers report what, the headings,
// the expanded state screen readers hear and the panels' reveal; the app
// owns `value` (the open items) and every look: the gallery's rows here,
// with the pointer's hover, the keyboard's focus ring, a press that dims,
// a chevron that turns (`group-aria-expanded:`) and panels that spring open
// and shut, all still with reduced motion. An FAQ opens one answer at a
// time; a settings page opens several sections, with controls inside and
// an accordion nested in its last one.

const pointer = platform.desktop;
/** The sizes of the page (`controlSize`): a pointer's compact tier, a touch screen's roomier one. */
const size = controlSize;

/** The hairline between two items. */
function Divider(props: { show: boolean }) {
  return <View style={{ height: props.show ? 1 : 0, backgroundColor: colors.line }} />;
}

/**
 * An item's heading: its trigger is the row (`disclosureTriggerLook`), the
 * title and a summary, then the chevron, which turns as the item opens
 * (`group-aria-expanded:`). A disabled one dims.
 */
function Heading(props: { title: string; detail?: string; leading?: JSX.Element; disabled?: boolean; level?: number }) {
  return (
    <AccordionHeader level={props.level}>
      <AccordionTrigger {...disclosureTriggerLook({ first: true, disabled: () => props.disabled })}>
        {props.leading}
        <RowLabel label={props.title} detail={props.detail} />
        <DisclosureChevron accordion />
      </AccordionTrigger>
    </AccordionHeader>
  );
}

/**
 * A panel's content, under its heading (`disclosurePanel`): indented with
 * the title, padded at the bottom. The padding is the content's, not the
 * panel's: a revealed panel is zero high while closed.
 */
function Body(props: { start?: number; gap?: number; rows?: boolean; children: JSX.Element }) {
  // The panel clips to its edges: `rows` keep room for their hover fill on both sides.
  return <View style={[disclosurePanel({ start: props.rows ? ROW_BLEED : props.start, gap: props.gap }), { paddingEnd: props.rows ? ROW_BLEED : 0 }]}>{props.children}</View>;
}

const FAQ: { value: string; icon: "spark" | "arrow-down" | "arrow-up" | "star" | "bell"; question: string; answer: string[]; disabled?: boolean }[] = [
  {
    value: "shipping",
    icon: "arrow-up",
    question: "When will my order ship?",
    answer: ["Orders placed before 2 pm leave the warehouse the same day.", "Standard delivery takes two to five working days; express arrives the next day."],
  },
  {
    value: "returns",
    icon: "arrow-down",
    question: "How do I return an item?",
    answer: ["Open the order, choose Return and print the label.", "Drop the parcel at any carrier point within 30 days: the refund lands in three to five days."],
  },
  {
    value: "warranty",
    icon: "star",
    question: "What does the warranty cover?",
    answer: ["Two years against defects in materials and workmanship.", "Repairs, parts and labour are included; accidental damage is not."],
  },
  {
    value: "gift",
    icon: "bell",
    question: "Can I add gift wrapping?",
    answer: ["Gift wrapping opens with the holiday season."],
    disabled: true,
  },
];

export function AccordionDemo() {
  const last = signal("—");

  function Faq() {
    const open = signal<string[]>(["shipping"]);
    const question = () => FAQ.find((q) => q.value === open()[0])?.question;
    return (
      <Card icon="collapsible" title="FAQ" subtitle="One open at a time; gift wrap comes later" right={<Badge label={open().length ? "1 open" : "All closed"} tone={open().length ? "accent" : "neutral"} />}>
        <Accordion
          value={open()}
          onChange={({ value }) => {
            open.set(value);
            last.set(value.length ? `FAQ: ${value.join(", ")}` : "FAQ: all closed");
          }}
        >
          {FAQ.map((q, i) => (
            <AccordionItem value={q.value} disabled={q.disabled}>
              <Divider show={i !== 0} />
              <Heading
                title={q.question}
                disabled={q.disabled}
                leading={
                  <View
                    style={{
                      width: size.control + 6,
                      height: size.control + 6,
                      borderRadius: 7,
                      alignItems: "center",
                      justifyContent: "center",
                      backgroundColor: open().includes(q.value) ? colors.light : colors.raised,
                      boxShadow: open().includes(q.value) ? finish.light.boxShadow : finish.chip.boxShadow,
                    }}
                    class="transition-colors duration-200 motion-reduce:transition-none"
                  >
                    <Icon name={q.icon} size={size.check} tint={open().includes(q.value) ? colors.onLight : colors.muted} />
                  </View>
                }
              />
              <AccordionPanel reveal accessibilityLabel={q.question}>
                <Body start={size.control + 6 + size.gap}>
                  {q.answer.map((line) => (
                    <Text style={{ fontSize: size.label, lineHeight: Math.round(size.label * 1.45), color: colors.muted }}>{line}</Text>
                  ))}
                </Body>
              </AccordionPanel>
            </AccordionItem>
          ))}
        </Accordion>
        <Text style={{ fontSize: size.detail, color: colors.faint }}>{question() ? `Reading: ${question()}` : "Pick a question to read its answer"}</Text>
      </Card>
    );
  }

  function Settings() {
    const SECTIONS = ["notifications", "privacy", "display", "advanced"];
    const open = signal<string[]>(["notifications"]);
    const nested = signal<string[]>([]);
    const alerts = signal({ messages: true, mentions: true, digest: false });
    const visibility = signal("Contacts");
    const textSize = signal<"small" | "default" | "large">("default");
    const cellular = signal(true);
    const bounds = signal(false);
    const onCount = () => Object.values(alerts()).filter(Boolean).length;
    const change = (value: string[]) => {
      open.set(value);
      last.set(`Settings: ${value.length ? value.join(", ") : "all closed"}`);
    };

    function Toggle(props: { label: string; detail: string; on: boolean; set: (on: boolean) => void }) {
      const look = switchLook(() => props.on, size.switch);
      return (
        <Switch
          checked={props.on}
          onChange={({ checked }) => {
            props.set(checked);
            last.set(`${props.label}: ${checked ? "on" : "off"}`);
          }}
          {...listRow({ first: true, style: { flexDirection: "row-reverse" } })}
          trackClass={look.trackClass}
          trackStyle={look.trackStyle}
          thumbClass={look.thumbClass}
          thumbStyle={look.thumbStyle}
        >
          <RowLabel label={props.label} detail={props.detail} />
        </Switch>
      );
    }

    function Choice(props: { label: string; detail: string }) {
      const on = () => visibility() === props.label;
      return (
        <Radio
          checked={on()}
          onChange={() => {
            visibility.set(props.label);
            last.set(`Profile visible to: ${props.label}`);
          }}
          // The row is the group the ring lightens with.
          class="group"
          {...listRow({ first: true })}
        >
          <RadioRing on={on()} />
          <RowLabel label={props.label} detail={props.detail} />
        </Radio>
      );
    }

    return (
      <Card
        icon="collapsible"
        title="Settings"
        subtitle="Several open at once, one nested"
        right={
          <Button
            label={open().length === SECTIONS.length ? "Collapse all" : "Expand all"}
            variant="secondary"
            size="small"
            onPress={() => change(open().length === SECTIONS.length ? [] : SECTIONS)}
          />
        }
      >
        <Accordion multiple value={open()} onChange={({ value }) => change(value)}>
          <AccordionItem value="notifications">
            <Heading title="Notifications" detail={`${onCount()} of 3 on`} />
            <AccordionPanel reveal accessibilityLabel="Notifications">
              <Body rows>
                <Toggle label="Messages" detail="A banner for every new message" on={alerts().messages} set={(on) => alerts.set({ ...alerts(), messages: on })} />
                <Toggle label="Mentions" detail="When someone writes your name" on={alerts().mentions} set={(on) => alerts.set({ ...alerts(), mentions: on })} />
                <Toggle label="Weekly digest" detail="A summary every Monday morning" on={alerts().digest} set={(on) => alerts.set({ ...alerts(), digest: on })} />
              </Body>
            </AccordionPanel>
          </AccordionItem>
          <Divider show />
          <AccordionItem value="privacy">
            <Heading title="Privacy" detail={`Profile visible to ${visibility().toLowerCase()}`} />
            <AccordionPanel reveal accessibilityLabel="Privacy">
              <Body rows>
                <RadioGroup accessibilityLabel="Profile visibility">
                  <Choice label="Everyone" detail="Anyone with the app can find you" />
                  <Choice label="Contacts" detail="Only people in your address book" />
                  <Choice label="Nobody" detail="Hidden from search and suggestions" />
                </RadioGroup>
              </Body>
            </AccordionPanel>
          </AccordionItem>
          <Divider show />
          <AccordionItem value="display">
            <Heading title="Display" detail={`Text size: ${textSize()}`} />
            <AccordionPanel reveal accessibilityLabel="Display">
              <Body start={0} gap={size.gap}>
                <Segmented
                  options={[
                    { value: "small", label: "Small" },
                    { value: "default", label: "Default" },
                    { value: "large", label: "Large" },
                  ]}
                  value={textSize()}
                  onChange={(value) => {
                    textSize.set(value);
                    last.set(`Text size: ${value}`);
                  }}
                  size={pointer ? "small" : "regular"}
                  fill
                />
                <View style={{ ...insetSurface(), padding: 12 }}>
                  <Text style={{ fontSize: { small: 13, default: 15, large: 18 }[textSize()], color: colors.text }}>The quick brown fox jumps over the lazy dog.</Text>
                </View>
              </Body>
            </AccordionPanel>
          </AccordionItem>
          <Divider show />
          <AccordionItem value="advanced">
            <Heading title="Advanced" detail="Options most people leave alone" />
            <AccordionPanel reveal accessibilityLabel="Advanced">
              <Body start={size.gap}>
                {/* An accordion inside a panel: its own value, one section at a time, headings a level down. */}
                <Accordion
                  value={nested()}
                  onChange={({ value }) => {
                    nested.set(value);
                    last.set(`Advanced: ${value.length ? value.join(", ") : "all closed"}`);
                  }}
                >
                  <AccordionItem value="network">
                    <Heading level={4} title="Network" detail={cellular() ? "Cellular data on" : "Wi-Fi only"} />
                    <AccordionPanel reveal accessibilityLabel="Network">
                      <Body rows>
                        <Toggle label="Use cellular data" detail="Sync when Wi-Fi is not around" on={cellular()} set={(on) => cellular.set(on)} />
                      </Body>
                    </AccordionPanel>
                  </AccordionItem>
                  <Divider show />
                  <AccordionItem value="developer">
                    <Heading level={4} title="Developer" detail="Tools for building the app" />
                    <AccordionPanel reveal accessibilityLabel="Developer">
                      <Body rows>
                        <Toggle label="Show layout bounds" detail="Outline every view on screen" on={bounds()} set={(on) => bounds.set(on)} />
                      </Body>
                    </AccordionPanel>
                  </AccordionItem>
                </Accordion>
              </Body>
            </AccordionPanel>
          </AccordionItem>
        </Accordion>
      </Card>
    );
  }

  function Last() {
    return (
      <Card icon="system" title="Last event">
        <LastEvent value={last()} hint="Open an item" />
      </Card>
    );
  }

  return <DemoPage cards={[Faq, Settings, Last]} />;
}
