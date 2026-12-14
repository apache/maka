import { mount, Text, View } from "nsh";
import { Pagination } from "nsh/base";
import { Window } from "nsh/desktop";

function pager(compact: boolean) {
  return (
    <Pagination
      testID={compact ? "compact" : "truncated"}
      page={10}
      totalPages={20}
      compact={compact}
      previousAccessibilityLabel="‹"
      nextAccessibilityLabel="›"
      class="gap-[3px]"
      itemClass="flex items-center justify-center border-2 w-[28px] h-[28px]"
    />
  );
}

mount(() => (
  <Window id="main">
    <View style={{ flex: 1, padding: 16, gap: 8, backgroundColor: "#ffffff" }}>
      <Text style={{ color: "#222222" }}>Compact · page 10 of 20</Text>
      {pager(true)}
      <Text style={{ color: "#222222" }}>Truncated · page 10 of 20</Text>
      {pager(false)}
    </View>
  </Window>
));
