import { effect, LayoutAnimation, signal, Text, untracked, View } from "nsh";
import { Icon } from "../../icons";
import { alpha, Button, colors, finish, Press, radius, Segmented, TERMINAL_COLUMN, TERMINAL_GAP, TERMINAL_ROW, terminal, tints } from "../../ui";
import { type Account, feeOf, type Order, type Side } from "./account";
import { grouped, type Stock, price } from "./market";
import { amountsHidden, sharesOf, usd } from "./parts";

const quantities = [50, 100, 500] as const;
const sides = [
  { value: "buy" as const, label: "Buy" },
  { value: "sell" as const, label: "Sell" },
];

/** A square 44 pt stepper button; a text button in the terminal. */
function Step(props: { icon: "plus" | "minus"; label: string; onPress: () => void }) {
  if (terminal) return <Button label={props.icon === "plus" ? "Raise" : "Lower"} accessibilityLabel={props.label} variant="secondary" onPress={props.onPress} />;
  return (
    <Press onPress={props.onPress} accessibilityLabel={props.label}>
      <View style={{ width: 44, height: 44, borderRadius: radius.control, alignItems: "center", justifyContent: "center", ...finish.pill, borderWidth: 1 }}>
        <If when={props.icon === "plus"} else={<View style={{ width: 14, height: 2, borderRadius: 1, backgroundColor: colors.text }} />}>
          <Icon name="plus" size={18} tint={colors.text} />
        </If>
      </View>
    </Press>
  );
}

/** A line of the review: a label and a value. */
function Line(props: { label: string; value: string; strong?: boolean }) {
  return (
    <View style={{ flexDirection: "row", alignItems: "baseline", minHeight: terminal ? TERMINAL_ROW : 24 }}>
      <Text style={{ flex: 1, fontSize: 14, color: colors.muted }}>{props.label}</Text>
      <Text style={{ fontSize: props.strong ? 17 : 14, fontWeight: props.strong ? "600" : "400", color: colors.text, fontVariant: ["tabular-nums"] }}>{props.value}</Text>
    </View>
  );
}

/**
 * The order ticket (the content of a sheet): side, a limit price stepper,
 * quantity chips and the estimated cost against what the account has;
 * reviewing expands the ticket (a layout animation) and placing changes the
 * simulated account, then calls `onPlaced`. Nothing is sent anywhere.
 */
export function Ticket(props: { open: () => boolean; account: Account; stock: Stock; side: () => Side; onSide: (side: Side) => void; onPlaced: (order: Order) => void }) {
  const limit = signal(props.stock.quote().last);
  /** Shares; null is all the account can buy or sell. */
  const chosen = signal<number | null>(100);
  const review = signal(false);
  // Each opening starts from the last price, not reviewing.
  effect(() => {
    if (!props.open()) return;
    untracked(() => {
      limit.set(props.stock.quote().last);
      review.set(false);
    });
  });
  const p = (v: number) => price(v, props.stock);
  const buying = () => props.side() === "buy";
  /** The most the cash buys at the limit, its fee included, or the shares held. */
  const most = () => (buying() ? Math.max(0, Math.floor((props.account.power() - 1) / (limit() * 1.0003))) : props.account.sellable(props.stock));
  const quantity = () => chosen() ?? most();
  const cost = () => limit() * quantity();
  // The most is an amount of the account's, a quantity picked here is not.
  const count = () => (chosen() === null ? sharesOf(quantity()) : grouped(quantity(), 0));
  const amount = (value: number) => (chosen() === null ? usd(value) : `$${grouped(value)}`);
  const fee = () => feeOf(cost());
  /** Why the order cannot be placed, if so. */
  const problem = () => {
    if (quantity() > 0 && quantity() <= most()) return null;
    if (buying()) return "Not enough buying power";
    if (most()) return `You can sell up to ${sharesOf(most())} shares`;
    return props.account.positions().some((p) => p.stock === props.stock) ? "Your orders to sell already take every share" : `You hold no ${props.stock.code} to sell`;
  };
  /** The share of the buying power or of the holding it takes. */
  const share = () => (buying() ? cost() / Math.max(1, props.account.power()) : quantity() / Math.max(1, most()));
  const expand = (open: boolean) => {
    LayoutAnimation.configureNext({ duration: 380, update: { type: "spring", springDamping: 0.86 }, create: { type: "easeInEaseOut", property: "opacity" }, delete: { type: "easeInEaseOut", property: "opacity" } });
    review.set(open);
  };
  const nudge = (steps: number) => limit.set(Math.max(props.stock.tick, Math.round(limit() / props.stock.tick + steps) * props.stock.tick));
  const tone = () => (props.side() === "buy" ? colors.up : colors.down);
  const verb = () => (props.side() === "buy" ? "Buy" : "Sell");
  return (
    <View style={{ gap: 16, paddingTop: terminal ? 0 : 4 }}>
      <View style={{ flexDirection: "row", alignItems: "baseline", gap: 8 }}>
        <Text style={{ flex: 1, fontSize: 20, fontWeight: "600", color: colors.text }}>
          {verb()} {props.stock.code}
        </Text>
        <Text style={{ fontSize: 12, color: colors.faint, fontVariant: ["tabular-nums"] }}>Simulated, nothing is sent</Text>
      </View>
      <Segmented options={sides} value={props.side()} onChange={(s) => props.onSide(s)} fill />
      <View style={{ gap: terminal ? 0 : 8 }}>
        <View style={{ flexDirection: "row", alignItems: "baseline" }}>
          <Text style={{ flex: 1, fontSize: 14, color: colors.muted }}>Limit price</Text>
          <Text
            onPress={() => limit.set(props.stock.quote().last)}
            role="button"
            hitSlop={10}
            style={{ fontSize: 13, color: colors.accent, fontVariant: ["tabular-nums"] }}
          >
            Use last {p(props.stock.quote().last)}
          </Text>
        </View>
        <View style={{ flexDirection: "row", alignItems: "center", gap: terminal ? TERMINAL_GAP : 10 }}>
          <Step icon="minus" label="Lower the price" onPress={() => nudge(-1)} />
          <View style={{ flex: 1, height: terminal ? TERMINAL_ROW : 44, borderRadius: radius.control, alignItems: "center", justifyContent: "center", backgroundColor: colors.inset, borderWidth: 1, borderColor: colors.border }}>
            <Text style={{ fontSize: 20, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>{p(limit())}</Text>
          </View>
          <Step icon="plus" label="Raise the price" onPress={() => nudge(1)} />
        </View>
      </View>
      <View style={{ gap: terminal ? 0 : 8 }}>
        <View style={{ flexDirection: "row", alignItems: "baseline" }}>
          <Text style={{ flex: 1, fontSize: 14, color: colors.muted }}>Quantity</Text>
          <Text style={{ fontSize: 13, color: colors.faint, fontVariant: ["tabular-nums"] }}>{count()} {quantity() === 1 ? "share" : "shares"}</Text>
        </View>
        <View style={{ flexDirection: "row", gap: terminal ? TERMINAL_GAP : 8 }}>
          <Each of={[...quantities, null]}>
            {(q) => (
              <View style={{ flex: 1 }}>
                <Press onPress={() => chosen.set(q())} accessibilityLabel={q() === null ? "As many as possible" : `${q()} shares`} accessibilityState={{ selected: chosen() === q() }}>
                  <View
                    style={{
                      height: terminal ? TERMINAL_ROW : 44,
                      borderRadius: radius.control,
                      alignItems: "center",
                      justifyContent: "center",
                      backgroundColor: chosen() === q() ? alpha(colors.text, 0.08) : colors.raised,
                      borderWidth: 1,
                      borderColor: chosen() === q() ? colors.text : colors.border,
                    }}
                  >
                    <Text style={{ fontSize: 14, fontWeight: "600", fontVariant: ["tabular-nums"], color: chosen() === q() ? colors.text : colors.muted }}>
                      {q() ?? "Max"}
                    </Text>
                  </View>
                </Press>
              </View>
            )}
          </Each>
        </View>
      </View>
      <View style={terminal ? undefined : { gap: 6, paddingTop: 2 }}>
        <View style={{ flexDirection: "row", alignItems: "baseline" }}>
          <Text style={{ flex: 1, fontSize: 14, color: colors.muted }}>Estimated {props.side() === "buy" ? "cost" : "proceeds"}</Text>
          <Text style={{ fontSize: 22, fontWeight: "600", color: colors.text, fontVariant: ["tabular-nums"] }}>{amount(cost())}</Text>
        </View>
        <If when={!terminal && !amountsHidden()}>
          <View style={{ height: 6, borderRadius: 3, backgroundColor: colors.raised, overflow: "hidden" }}>
            <View style={{ width: `${Math.min(100, share() * 100)}%`, height: 6, borderRadius: 3, backgroundColor: problem() ? colors.danger : tone() }} />
          </View>
        </If>
        <Text style={{ fontSize: 12, color: problem() ? colors.danger : colors.faint, fontVariant: ["tabular-nums"] }}>
          {problem() ?? (buying() ? amountsHidden() ? "Within your buying power" : `${(share() * 100).toFixed(1)}% of ${usd(props.account.power(), 0)} buying power` : `${count()} of ${sharesOf(most())} shares available`)}
        </Text>
      </View>
      <If
        when={review()}
        else={<Button label={`Review ${verb().toLowerCase()}`} disabled={problem() !== null} onPress={() => expand(true)} />}
      >
        <View
          style={{
            gap: terminal ? 0 : 12,
            // The terminal's border takes a row and a column on each side: the rest of them is padding.
            paddingVertical: terminal ? TERMINAL_ROW - 1 : 14,
            paddingHorizontal: terminal ? 2 * TERMINAL_COLUMN - 1 : 14,
            borderRadius: radius.inset,
            borderCurve: "continuous",
            borderWidth: 1,
            borderColor: tone(),
            backgroundColor: props.side() === "buy" ? tints.up : tints.down,
          }}
        >
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <Text style={{ flex: 1, fontSize: 15, fontWeight: "600", color: tone() }}>
              {verb()} {count()} {props.stock.code}
            </Text>
            <Text style={{ fontSize: 12, color: colors.muted, fontVariant: ["tabular-nums"] }}>Limit, day</Text>
          </View>
          <View style={{ gap: terminal ? 0 : 2 }}>
            <Line label="Limit" value={p(limit())} />
            <Line label="Fees (est.)" value={amount(fee())} />
            <Line label="Total" value={amount(props.side() === "buy" ? cost() + fee() : cost() - fee())} strong />
          </View>
          <View style={{ flexDirection: "row", gap: terminal ? TERMINAL_GAP : 10, marginTop: terminal ? TERMINAL_ROW : 0 }}>
            <View style={{ flex: 1 }}>
              <Button label="Edit" variant="secondary" onPress={() => expand(false)} />
            </View>
            <View style={{ flex: 2 }}>
              <Button
                label={`Place ${verb().toLowerCase()} order`}
                disabled={problem() !== null}
                onPress={() => {
                  const order = props.account.place(props.stock, props.side(), quantity(), limit());
                  expand(false);
                  props.onPlaced(order);
                }}
              />
            </View>
          </View>
        </View>
      </If>
    </View>
  );
}
