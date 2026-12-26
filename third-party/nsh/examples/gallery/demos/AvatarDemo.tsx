import { type JSX, platform, reduceMotion, signal, Text, View } from "nsh";
import { Avatar, AvatarGroup, Button } from "nsh/base";
import {
  alpha,
  AVATAR_BROKEN,
  avatarIdentity,
  avatarPortrait,
  Badge,
  Caption,
  Card,
  colors,
  DemoPage,
  focusRing,
  hovered,
  photoUrl,
  Segmented,
  Button as UiButton,
} from "../ui";

/**
 * A member's picture: a maintainer's GitHub portrait, but Floyd Wang's is a white disc that glares beside the other
 * portraits in dark, so he shows one of the gallery's photographs instead (the night launch, on no other avatar of
 * this page). The same picture in either appearance, so a person keeps their face as the theme changes.
 */
const portrait = (name: string) => (name === "Floyd Wang" ? photoUrl("moon", "360x360") : avatarPortrait(name));

/** An avatar's image status as people say it. */
const said: Record<string, string> = { idle: "Nothing to load", loading: "Loading", loaded: "Loaded", error: "Failed" };
const say = (status: string) => said[status] ?? status;

// `nsh/base`'s `Avatar` owns the image's loading state (the fallback while
// it loads, after `fallbackDelay`, and when it fails; the image once it has
// loaded) and what screen readers hear (an image named after the person);
// `AvatarGroup` shows the first `limit` avatars and its overflow while more
// people are in it. The look is the gallery's: initials on a tint of the
// person's hue, a ring of the card's surface around stacked avatars, a
// presence dot over the picture whose color fades as it changes, an image
// that fades in; none of the motion with reduced motion.

const pointer = platform.idiom === "desktop";

type Presence = "online" | "away" | "busy" | "offline";
const PRESENCE: Presence[] = ["online", "away", "busy", "offline"];
const presenceColor = (p: Presence) =>
  p === "online" ? colors.up : p === "away" ? colors.warn : p === "busy" ? colors.danger : colors.faint;

const fade = (ms: number) => (reduceMotion() ? "" : `transition-opacity duration-${ms} ease-out`);

/**
 * An avatar in the gallery's look: `side` points round, the initials on a
 * tint of the person's hue (their size a third of the side), the picture
 * round over them. `ring` draws a ring of the card's surface around it, as
 * stacked avatars and a profile's picture have: the surface showing round
 * the avatar, not a border of it, since a border draws over what is inside
 * and its arc would cross a badge. Its children (a presence dot, a badge)
 * sit over the picture and the ring, unclipped.
 */
function Person(props: {
  name?: string;
  side: number;
  src?: string;
  label?: string;
  ring?: boolean;
  delay?: number;
  fadeIn?: boolean;
  fallback?: JSX.Element;
  onStatus?: (status: string) => void;
  children?: JSX.Element;
}) {
  const id = () => avatarIdentity(props.name ?? "");
  const round = () => `rounded-full overflow-hidden`;
  return (
    <View
      style={{
        width: props.side,
        height: props.side,
        flexShrink: 0,
        ...(props.ring ? { borderRadius: props.side / 2, padding: 2, backgroundColor: colors.surface } : {}),
      }}
    >
    <Avatar
      src={props.src}
      name={props.name}
      accessibilityLabel={props.label}
      fallbackDelay={props.delay}
      onStatusChange={({ status }) => props.onStatus?.(status)}
      style={{ flex: 1 }}
      // A hairline of the text color and the muted fill under the picture,
      // so a white portrait keeps its edge on a white card and in dark.
      imageClass={`${round()} border border-foreground/10 bg-muted ${props.fadeIn ? fade(300) : ""}`}
      fallbackClass={`${round()} items-center justify-center font-semibold text-[${Math.round(props.side / 2.8)}px] text-[${id().foreground}]`}
      fallbackStyle={{ backgroundColor: id().background, borderWidth: 1, borderColor: id().border }}
      fallback={props.fallback}
    />
      {props.children}
    </View>
  );
}

/** A presence dot at the avatar's bottom-right, ringed by the card's surface:
 * placed by the circle, not the square around it, its center just inside
 * the picture's edge (0.62 of the radius down and right of the middle), so
 * it reads as on the picture rather than beside it. */
function Dot(props: { presence: Presence; side: number }) {
  const d = () => Math.max(8, Math.round(props.side / 4));
  const inset = () => Math.round((props.side / 2) * (1 - 0.62) - d() / 2);
  return (
    <View
      class={reduceMotion() ? "" : "transition-colors duration-200"}
      style={{
        position: "absolute",
        right: inset(),
        bottom: inset(),
        width: d(),
        height: d(),
        borderRadius: d() / 2,
        borderWidth: 2,
        borderColor: colors.surface,
        backgroundColor: props.presence === "offline" ? colors.surface : presenceColor(props.presence),
        ...(props.presence === "offline" ? { borderWidth: 2, borderColor: colors.faint } : {}),
      }}
    />
  );
}

/** Lucide's user glyph, for someone without a name. */
function UserGlyph(props: { size: number; tint: string }) {
  const s = () => props.size;
  return (
    <View style={{ width: s(), height: s(), alignItems: "center" }}>
      <View style={{ width: s() * 0.42, height: s() * 0.42, borderRadius: s(), borderWidth: 1.75, borderColor: props.tint, marginTop: s() * 0.06 }} />
      <View
        style={{
          width: s() * 0.72,
          height: s() * 0.34,
          marginTop: s() * 0.08,
          borderTopLeftRadius: s(),
          borderTopRightRadius: s(),
          borderWidth: 1.75,
          borderBottomWidth: 0,
          borderColor: props.tint,
        }}
      />
    </View>
  );
}

// NSH's maintainers come first and have their GitHub pictures (`avatarPortrait`); everyone
// else shows initials.
const TEAM: { name: string; role: string; presence: Presence }[] = [
  { name: "Jason Lee", role: "Design & Platforms", presence: "online" },
  { name: "Sunli", role: "Runtime & VM", presence: "busy" },
  { name: "Floyd Wang", role: "Components", presence: "online" },
  { name: "Alan Turing", role: "Research", presence: "away" },
  { name: "Edsger Dijkstra", role: "Reviews", presence: "offline" },
];

const MEMBERS = [
  "Jason Lee",
  "Sunli",
  "Floyd Wang",
  "Alan Turing",
  "Edsger Dijkstra",
  "Barbara Liskov",
  "Donald Knuth",
  "Frances Allen",
  "Margaret Hamilton",
  "Claude Shannon",
  "Radia Perlman",
  "Ken Thompson",
];

/**
 * Avatar and AvatarGroup: a team with presence dots, a stacked group with
 * its overflow, a comment thread, a profile header whose picture changes,
 * pictures that load, fail and are missing, and an image that fades in
 * without the fallback flashing first.
 */
export function AvatarDemo() {
  const last = signal("—");
  const row = pointer ? 32 : 40;
  const body = pointer ? 13 : 15;
  const note = pointer ? 12 : 13;

  function Team() {
    const presence = signal<Presence[]>(TEAM.map((m) => m.presence));
    const online = () => presence().filter((p) => p === "online").length;
    return (
      <Card title="Team" subtitle="Presence dots; press one to change theirs" right={<Badge label={`${online()} online`} tone="up" />}>
        <View>
          <Each of={TEAM}>
            {(m, i) => {
              const p = () => presence()[i()];
              return (
                <Button
                  onPress={() => {
                    const next = PRESENCE[(PRESENCE.indexOf(p()) + 1) % PRESENCE.length];
                    presence.set(presence().map((v, j) => (j === i() ? next : v)));
                    last.set(`${m().name}: ${next}`);
                  }}
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    gap: 12,
                    minHeight: pointer ? 44 : 60,
                    paddingHorizontal: 8,
                    marginHorizontal: -8,
                    borderRadius: 8,
                    borderTopWidth: i() === 0 ? 0 : 1,
                    borderTopColor: colors.line,
                  }}
                  hoverStyle={hovered()}
                  activeStyle={{ backgroundColor: alpha(colors.text, 0.08) }}
                  focusVisibleStyle={focusRing()}
                >
                  <Person name={m().name} side={row} src={portrait(m().name)} label={`${m().name}, ${p()}`}>
                    <Dot presence={p()} side={row} />
                  </Person>
                  <View style={{ flex: 1, gap: 2 }}>
                    <Text style={{ fontSize: body, fontWeight: "500", color: colors.text }}>{m().name}</Text>
                    <Text style={{ fontSize: note, color: colors.muted }}>{m().role}</Text>
                  </View>
                  <Text style={{ fontSize: note, color: presenceColor(p()) }}>{p()}</Text>
                </Button>
              );
            }}
          </Each>
        </View>
      </Card>
    );
  }

  function Stacked() {
    const count = signal(9);
    const limit = signal<"3" | "4" | "5">("4");
    const shown = () => Number(limit());
    const side = pointer ? 32 : 40;
    const people = () => MEMBERS.slice(0, count());
    const more = () => Math.max(0, count() - shown());
    return (
      <Card title="Stacked group" subtitle="The first few overlap; a count for the rest" right={<Badge label={`${count()} members`} />}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 12 }}>
          <AvatarGroup
            limit={shown()}
            accessibilityLabel={`${count()} members`}
            class="flex-row items-center"
            overflowClass={`items-center justify-center rounded-full ${reduceMotion() ? "" : "transition-colors duration-200"}`}
            overflowStyle={{ width: side, height: side, marginLeft: -side / 4, borderWidth: 2, borderColor: colors.surface, backgroundColor: colors.raised }}
            overflowAccessibilityLabel={`${more()} more people`}
            overflow={<Text style={{ fontSize: side / 3.2, fontWeight: "600", color: colors.muted, fontVariant: ["tabular-nums"] }}>{`+${more()}`}</Text>}
          >
            <Each of={people()}>
              {(name, i) => (
                <View style={{ marginLeft: i() === 0 ? 0 : -side / 4 }}>
                  <Person name={name()} side={side} ring src={portrait(name())} />
                </View>
              )}
            </Each>
          </AvatarGroup>
          <Text style={{ flex: 1, fontSize: note, color: colors.muted }}>{more() > 0 ? `and ${more()} more` : "everyone shown"}</Text>
        </View>
        <Segmented
          options={[
            { value: "3", label: "3 shown" },
            { value: "4", label: "4 shown" },
            { value: "5", label: "5 shown" },
          ]}
          value={limit()}
          onChange={(v) => {
            limit.set(v);
            last.set(`Limit: ${v}`);
          }}
          size="small"
        />
        <View style={{ flexDirection: "row", gap: 8 }}>
          <UiButton label="Add member" icon="plus" size="small" disabled={count() >= MEMBERS.length} onPress={() => (count.set(count() + 1), last.set(`Members: ${count()}`))} />
          <UiButton label="Remove" icon="minus" size="small" variant="ghost" disabled={count() <= 1} onPress={() => (count.set(count() - 1), last.set(`Members: ${count()}`))} />
        </View>
        <Caption label="Viewers of a long list: only the three shown are made" note="1,284 viewers" />
        <AvatarGroup
          limit={3}
          total={1284}
          accessibilityLabel="1,284 viewers"
          class="flex-row items-center"
          overflowClass="items-center justify-center rounded-full px-2"
          overflowStyle={{ height: 28, marginLeft: -6, borderWidth: 2, borderColor: colors.surface, backgroundColor: colors.raised }}
          overflowAccessibilityLabel="1,281 more viewers"
          overflow={<Text style={{ fontSize: 11, fontWeight: "600", color: colors.muted, fontVariant: ["tabular-nums"] }}>+1.3k</Text>}
        >
          <Each of={["Jason Lee", "Sunli", "Floyd Wang"]}>
            {(name, i) => (
              <View style={{ marginLeft: i() === 0 ? 0 : -6 }}>
                <Person name={name()} side={28} ring src={portrait(name())} label="" />
              </View>
            )}
          </Each>
        </AvatarGroup>
      </Card>
    );
  }

  function Thread() {
    const comments = [
      { name: "Sunli", time: "2h", text: "The compiler change is in. Benchmarks look steady.", src: portrait("Sunli"), reply: false },
      { name: "Alan Turing", time: "1h", text: "Did the cold start move? The last run was noisy.", src: AVATAR_BROKEN, reply: true },
      { name: "Barbara Liskov", time: "40m", text: "Same as before within a millisecond.", src: undefined, reply: true },
    ];
    return (
      <Card title="Comment thread" subtitle="Pictures beside the names, decorative for screen readers">
        <View style={{ gap: 14 }}>
          <Each of={comments}>
            {(c) => (
              <View style={{ flexDirection: "row", gap: 10, paddingLeft: c().reply ? (pointer ? 28 : 34) : 0 }}>
                <Person name={c().name} side={pointer ? 24 : 30} src={c().src} label="" />
                <View style={{ flex: 1, gap: 2 }}>
                  <Text style={{ fontSize: note, color: colors.muted }}>
                    <Text style={{ fontWeight: "600", color: colors.text }}>{c().name}</Text>
                    {`  ${c().time}`}
                  </Text>
                  <Text style={{ fontSize: body, lineHeight: body * 1.45, color: colors.text }}>{c().text}</Text>
                </View>
              </View>
            )}
          </Each>
        </View>
      </Card>
    );
  }

  function Profile() {
    const pictures = ["Jason Lee", "Sunli", "Floyd Wang"];
    const picture = signal<number | null>(0);
    const status = signal("idle");
    const side = pointer ? 64 : 76;
    return (
      // The badge once the picture is in; nothing to say before.
      <Card title="Profile header" subtitle="Fades in on a change; initials without one" right={status() === "loaded" ? <Badge label="Loaded" tone="up" /> : undefined}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 16 }}>
          <Person
            name="Jason Lee"
            side={side}
            ring
            fadeIn
            src={picture() === null ? undefined : portrait(pictures[picture()!])}
            onStatus={(s) => {
              status.set(s);
              last.set(`Profile picture: ${say(s).toLowerCase()}`);
            }}
          >
            <View
              style={{
                position: "absolute",
                right: 0,
                bottom: 0,
                paddingHorizontal: 6,
                height: 20,
                borderRadius: 10,
                justifyContent: "center",
                borderWidth: 2,
                borderColor: colors.surface,
                backgroundColor: colors.accentFill,
              }}
            >
              <Text style={{ fontSize: 10, fontWeight: "700", color: colors.onAccent }}>PRO</Text>
            </View>
          </Person>
          <View style={{ flex: 1, gap: 3 }}>
            <Text style={{ fontSize: pointer ? 17 : 19, fontWeight: "600", color: colors.text }}>Jason Lee</Text>
            <Text style={{ fontSize: note, color: colors.muted }}>@huacnlee · Native Shell</Text>
            <Text style={{ fontSize: note, color: colors.faint, }}>github.com/huacnlee</Text>
          </View>
        </View>
        <View style={{ flexDirection: "row", gap: 8 }}>
          <UiButton
            label="Change picture"
            icon="photos"
            size="small"
            variant="secondary"
            onPress={() => {
              picture.set(((picture() ?? -1) + 1) % pictures.length);
              last.set("Profile picture: changed");
            }}
          />
          <UiButton
            label="Remove picture"
            icon="trash"
            size="small"
            variant="ghost"
            disabled={picture() === null}
            onPress={() => {
              picture.set(null);
              last.set("Profile picture: removed");
            }}
          />
        </View>
      </Card>
    );
  }

  function States() {
    // A new key makes the avatars again, so their loads run once more.
    const round = signal(0);
    const statuses = signal<Record<string, string>>({});
    const cases = [
      { key: "loads", title: "Loads", name: "Floyd Wang", src: portrait("Floyd Wang") },
      { key: "fails", title: "Fails", name: "Alan Turing", src: AVATAR_BROKEN },
      { key: "none", title: "No picture", name: "Donald Knuth", src: undefined },
      { key: "anon", title: "No name", name: undefined, src: undefined },
    ];
    const side = pointer ? 44 : 52;
    return (
      <Card title="Loading and failing" subtitle="While loading, on failure, and without one">
        {/* Columns apart, so one column's status never runs into the next one's. */}
        <View style={{ flexDirection: "row", justifyContent: "space-between", gap: 16 }}>
          <Each of={cases}>
            {(c) => (
              <View style={{ alignItems: "center", gap: 6, flex: 1 }}>
                <Each of={[round()]}>
                  {() => (
                  <Person
                    name={c().name}
                    side={side}
                    src={c().src}
                    label={c().name ?? "Guest"}
                    fallback={c().name ? undefined : <UserGlyph size={side * 0.5} tint={colors.muted} />}
                    onStatus={(s) => statuses.set({ ...statuses(), [c().key]: s })}
                  />
                  )}
                </Each>
                <Text style={{ fontSize: note, fontWeight: "500", color: colors.text }}>{c().title}</Text>
                <Text style={{ fontSize: note - 1, color: colors.muted }}>{say(statuses()[c().key] ?? "idle")}</Text>
              </View>
            )}
          </Each>
        </View>
        <UiButton
          label="Load again"
          icon="play"
          size="small"
          variant="secondary"
          onPress={() => {
            statuses.set({});
            round.set(round() + 1);
            last.set("Loaded again");
          }}
        />
      </Card>
    );
  }

  function Delay() {
    const round = signal(0);
    // When the delayed picture came in, which decides whether its fallback showed.
    const loadedAt = signal<number | null>(null);
    let start = Date.now();
    const delayed = (s: string) => {
      if (s === "loaded") loadedAt.set(Date.now() - start);
    };
    const verdict = () => {
      const at = loadedAt();
      if (at === null) return "Loading the pictures";
      return at < 400 ? `In ${at} ms, inside the 400 ms: no fallback flashed` : `In ${at} ms: the fallback showed from 400 ms`;
    };
    const side = pointer ? 44 : 52;
    return (
      <Card title="Without a flash" subtitle="The fallback waits 400 ms; the picture fades in">
        <View style={{ flexDirection: "row", gap: 24 }}>
          <Each of={[round()]}>
            {() => (
            <>
            <View style={{ alignItems: "center", gap: 6 }}>
              <Person name="Sunli" side={side} src={portrait("Sunli")} />
              <Text style={{ fontSize: note, color: colors.muted }}>No delay</Text>
            </View>
            <View style={{ alignItems: "center", gap: 6 }}>
              <Person name="Sunli" side={side} src={portrait("Sunli")} delay={400} fadeIn onStatus={delayed} />
              <Text style={{ fontSize: note, color: colors.muted }}>400 ms, fades in</Text>
            </View>
            </>
            )}
          </Each>
        </View>
        <Text style={{ fontSize: note, color: colors.muted, fontVariant: ["tabular-nums"] }}>{verdict()}</Text>
        <UiButton
          label="Replay"
          icon="play"
          size="small"
          variant="secondary"
          onPress={() => {
            start = Date.now();
            loadedAt.set(null);
            round.set(round() + 1);
            last.set("Replay");
          }}
        />
      </Card>
    );
  }

  function Last() {
    return (
      <Card title="Last change">
        <Caption label={last()} note={pointer ? "Tab to a member, Space changes their presence" : "Tap a member"} />
      </Card>
    );
  }

  return <DemoPage cards={[Team, Stacked, Thread, Profile, States, Delay, Last]} />;
}
