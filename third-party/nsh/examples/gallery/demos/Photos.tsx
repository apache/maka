import { computed, Image, List, signal, Text, untracked, View } from "nsh";
import { createAnimatedValue } from "nsh";
import { platform } from "nsh";
import { bindRefresh, Button, colors, columnsFor, desktop, paneWidth, photoNames, photoUrl, Press, radius, scrollbarTheme, TERMINAL_COLUMN, TERMINAL_ROW, terminal, type Tone, toneColor } from "../ui";

/** The gallery's scroll bar, starting below the compact bar laid over the list's top. */
const belowBar = {
  ...scrollbarTheme,
  vertical: { ...scrollbarTheme.vertical, class: scrollbarTheme.vertical?.class?.replace("inset-y-0", "top-11 bottom-0") },
};

type Photo = { id: number; title: string; author: string; tone: Tone; views: number };

const authors = ["Ada", "Linus", "Grace", "Ken", "Barbara"];
const tones: Tone[] = ["accent", "info", "warn", "up", "danger"];
const places = ["Harbor", "Ridge", "Old town", "Dunes", "Canal", "Orchard", "Quarry", "Pier", "Meadow"];
const PAGE = 200;

function makePhotos(from: number, count: number): Photo[] {
  return Array.from({ length: count }, (_, i) => {
    const id = from + i;
    return {
      id,
      title: `${places[id % places.length]} ${String(id).padStart(4, "0")}`,
      author: authors[id % authors.length],
      tone: tones[id % tones.length],
      views: ((id * 7919) % 9800) + 120,
    };
  });
}

/** 1234 → "1,234" (no Intl in the runtime). */
const grouped = (n: number) => String(n).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
const compact = (n: number) => (n >= 1000 ? `${(n / 1000).toFixed(1)}k` : String(n));

function PhotoRow(props: { photo: Photo }) {
  return (
    <Press accessibilityLabel={props.photo.title}>
      <View style={{ flexDirection: "row", alignItems: "center", gap: 12, paddingHorizontal: 16, height: 76 }}>
        <Image
          src={photoUrl(photoNames[props.photo.id % photoNames.length], "360x360")}
          style={{
            width: 56,
            height: 56,
            borderRadius: radius.inset,
            borderCurve: "continuous",
            borderWidth: 1,
            borderColor: colors.line,
            // Under the picture until it loads.
            backgroundColor: colors.raised,
          }}
        />
        <View style={{ flex: 1, gap: 4, alignSelf: "stretch", justifyContent: "center", borderBottomWidth: 1, borderBottomColor: colors.line }}>
          <Text style={{ numberOfLines: 1, fontSize: 15, fontWeight: "600", color: colors.text }}>
            {props.photo.title}
          </Text>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
            <View style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: toneColor(props.photo.tone) }} />
            <Text style={{ fontSize: 13, color: colors.muted }}>{props.photo.author}</Text>
            <Text style={{ fontSize: 13, color: colors.faint, fontVariant: ["tabular-nums"] }}>· {compact(props.photo.views)} views</Text>
          </View>
        </View>
        <Text style={{ fontSize: 13, color: colors.faint, fontVariant: ["tabular-nums"] }}>#{props.photo.id}</Text>
      </View>
    </Press>
  );
}

/** A photo in the desktop layout's grid: the picture over its title and
 * author, a fill under the pointer. */
function PhotoTile(props: { photo: Photo }) {
  return (
    <Press accessibilityLabel={props.photo.title}>
      <View class="hover:bg-card" style={{ padding: 6, gap: 8, borderRadius: radius.card, borderCurve: "continuous" }}>
        <Image
          src={photoUrl(photoNames[props.photo.id % photoNames.length], "small")}
          style={{
            width: "100%",
            aspectRatio: 4 / 3,
            borderRadius: radius.inset,
            borderCurve: "continuous",
            borderWidth: 1,
            borderColor: colors.line,
            // Under the picture until it loads.
            backgroundColor: colors.raised,
          }}
        />
        <View style={{ gap: 3, paddingHorizontal: 4, paddingBottom: 4 }}>
          <View style={{ flexDirection: "row", alignItems: "baseline", gap: 8 }}>
            <Text style={{ numberOfLines: 1, flex: 1, fontSize: 14, fontWeight: "600", color: colors.text }}>
              {props.photo.title}
            </Text>
            <Text style={{ fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>#{props.photo.id}</Text>
          </View>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
            <View style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: toneColor(props.photo.tone) }} />
            <Text style={{ numberOfLines: 1, fontSize: 12, color: colors.muted }}>
              {props.photo.author} · {compact(props.photo.views)} views
            </Text>
          </View>
        </View>
      </View>
    </Press>
  );
}

/** The stream: rows on phones, a grid of as many columns as fit (at least
 * 200 pt each) in the desktop layout. */
export function Photos() {
  const wide = desktop();
  const columns = computed(() => (wide ? columnsFor(200, 8, undefined, 16) : 1));
  const photos = signal(makePhotos(1, 1000));
  const refreshing = signal(false);
  // Scroll offset, fed natively: the header's parallax, its fade and the
  // compact bar run without any JS per frame.
  const scrollY = createAnimatedValue(0);

  const refresh = () => {
    refreshing.set(true);
    setTimeout(() => {
      photos.set(makePhotos(1, 1000));
      refreshing.set(false);
    }, 800);
  };
  const refreshKey = bindRefresh(refresh);
  const loadMore = () => {
    const current = photos();
    console.log("loading more after", current.length);
    photos.set([...current, ...makePhotos(current.length + 1, PAGE)]);
  };

  // Functions: the desktop grid builds them again with its list.
  const hero = () => (
    <View
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: terminal ? 2 * TERMINAL_COLUMN : 16,
        // On the pictures' edges: a tile keeps 6pt around its own.
        paddingHorizontal: terminal ? 0 : wide ? 6 : 16,
        paddingTop: wide ? 0 : 8,
        paddingBottom: terminal ? TERMINAL_ROW : 12,
        opacity: scrollY.interpolate({ inputRange: [0, 60], outputRange: [1, 0] }),
        // Moves at half speed: the list slides over it.
        translate: [0, scrollY.interpolate({ inputRange: [-200, 0, 300], outputRange: [0, 0, 150] })],
      }}
    >
      <View style={{ flex: 1, minWidth: 0, gap: terminal ? 0 : 4 }}>
        <Text style={{ fontSize: 20, fontWeight: "600", letterSpacing: -0.2, color: colors.text }}>Photo stream</Text>
        <Text style={{ fontSize: 13, color: colors.muted, fontVariant: ["tabular-nums"] }}>
          {grouped(photos().length)} photos, {PAGE} more at the end{platform.desktop ? "" : ". Pull to refresh"}
        </Text>
      </View>
      {/* The mouse does not pull scroll views down: desktops refresh here. */}
      <If when={platform.desktop}>
        <Button
          label={refreshing() ? "Refreshing…" : refreshKey ? `Refresh ${refreshKey}` : "Refresh"}
          variant="secondary"
          disabled={refreshing()}
          onPress={refresh}
        />
      </If>
    </View>
  );

  // Built here on phones, as the desktop grid builds its own.
  const phoneHero = wide ? null : hero();

  const footer = () => <Text style={{ textAlign: "center", fontSize: 13, color: colors.faint, padding: 16 }}>Loading {PAGE} more…</Text>;
  return (
    <View style={{ flex: 1, backgroundColor: colors.background }}>
      <If
        when={wide}
        else={
          <List
            testID="photos"
            each={photos()}
            estimatedItemSize={76}
            style={{ flex: 1 }}
            contentStyle={{ paddingBottom: 24 }}
            scrollValue={scrollY}
            refreshing={refreshing()}
            onRefresh={refresh}
            onLoadMore={loadMore}
            header={phoneHero}
            footer={footer()}
          >
            {(photo) => <PhotoRow photo={photo()} />}
          </List>
        }
      >
        {/* Rebuilt when the number of columns changes. */}
        {(() => {
          const n = columns();
          const tile = untracked(() => ((paneWidth() - 48) / n) * 0.75 + 60);
          return (
            <List
              testID="photos"
              each={photos()}
              numColumns={n}
              estimatedItemSize={tile}
              style={{ flex: 1 }}
              // Two columns between tiles in the terminal (from 24pt): a
              // tile's count is not read as the next tile's title.
              contentStyle={{ padding: 24, rowGap: 16, columnGap: platform.idiom === "terminal" ? 24 : 16 }}
              scrollValue={scrollY}
              refreshing={refreshing()}
              onRefresh={refresh}
              onLoadMore={loadMore}
              header={hero()}
              footer={footer()}
              scrollbar={belowBar}
            >
              {(photo) => <PhotoTile photo={photo()} />}
            </List>
          );
        })()}
      </If>
      {/* The compact bar fades in once the hero has scrolled away. */}
      <View
        style={{
          pointerEvents: "none",
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          height: 44,
          // On the grid's pictures: its padding and the tile's.
          paddingHorizontal: wide && !terminal ? 30 : 16,
          flexDirection: "row",
          alignItems: "center",
          gap: 8,
          backgroundColor: colors.background,
          borderBottomWidth: 1,
          borderBottomColor: colors.border,
          opacity: scrollY.interpolate({ inputRange: [56, 88], outputRange: [0, 1] }),
          translate: [0, scrollY.interpolate({ inputRange: [56, 88], outputRange: [-8, 0] })],
        }}
      >
        <Text style={{ flex: 1, fontSize: 15, fontWeight: "600", color: colors.text }}>Photo stream</Text>
        <Text style={{ fontSize: 13, color: colors.muted, fontVariant: ["tabular-nums"] }}>{grouped(photos().length)} photos</Text>
      </View>
    </View>
  );
}
