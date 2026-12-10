import { expect, open, test } from "nsh/test";

test("role selectors and accessibility tree skip accessibility-hidden subtrees", async () => {
  const app = await open("./AccessibilityHidden.tsx");

  // accessibilityElementsHidden and importantForAccessibility="no-hide-descendants"
  // hide the entire subtree from both `accessibility()` and `role:` selectors.
  expect(app.shows("role:button[Hidden button]")).toBe(false);
  expect(app.count("role:button[Hidden button]")).toBe(0);
  expect(app.accessibility("id:hidden-btn")).toBeNull();
  await expect(app.press("role:button[Hidden button]")).rejects.toMatchObject({
    code: "ERR_NSH_TEST_NOT_FOUND",
  });

  expect(app.shows("role:button[No hide button]")).toBe(false);
  expect(app.count("role:button[No hide button]")).toBe(0);
  expect(app.accessibility("id:no-hide-btn")).toBeNull();

  // `importantForAccessibility="no"` and `accessible={false}` do not hide descendants.
  expect(app.shows("role:button[Kept button]")).toBe(true);
  expect(app.accessibility("role:button[Kept button]")?.name).toBe("Kept button");
  expect(app.shows("role:button[Kept accessible button]")).toBe(true);
  expect(app.accessibility("role:button[Kept accessible button]")?.name).toBe("Kept accessible button");

  // `text:`, `id:` and `layout()` still see drawn views inside hidden subtrees.
  expect(app.shows("text:Hidden button")).toBe(true);
  expect(app.shows("id:hidden-btn")).toBe(true);
  expect(app.layout("id:hidden-btn")).not.toBeNull();
  expect(app.shows("text:No hide button")).toBe(true);
  expect(app.shows("id:no-hide-btn")).toBe(true);
  expect(app.layout("id:no-hide-btn")).not.toBeNull();

  // A visible button sharing a name with a hidden one resolves unambiguously.
  expect(app.count("role:button[Duplicate]")).toBe(1);
  await app.press("role:button[Duplicate]");
  expect(app.texts()).toContain("Pressed: dup-visible");

  // Reactive `accessibilityElementsHidden` updates toggle `role:` and `accessibility()`,
  // while `id:` and `layout()` keep seeing the drawn view in both states.
  expect(app.shows("role:button[Reactive button]")).toBe(false);
  expect(app.accessibility("id:reactive-btn")).toBeNull();
  expect(app.shows("id:reactive-btn")).toBe(true);
  expect(app.layout("id:reactive-btn")).not.toBeNull();
  await app.press("role:button[Toggle reactive]");
  expect(app.shows("role:button[Reactive button]")).toBe(true);
  expect(app.accessibility("role:button[Reactive button]")?.name).toBe("Reactive button");
  await app.press("role:button[Toggle reactive]");
  expect(app.shows("role:button[Reactive button]")).toBe(false);
  expect(app.accessibility("id:reactive-btn")).toBeNull();
  expect(app.shows("id:reactive-btn")).toBe(true);

  // Closed keepMounted AccordionPanel hides its region and children until opened.
  expect(app.shows("role:region[Details]")).toBe(false);
  expect(app.shows("role:button[Inside panel]")).toBe(false);
  expect(app.accessibility("id:accordion-panel")).toBeNull();
  expect(app.accessibility("id:panel-btn")).toBeNull();

  await app.press("role:button[Details]");
  expect(app.shows("role:region[Details]")).toBe(true);
  expect(app.shows("role:button[Inside panel]")).toBe(true);
  expect(app.accessibility("role:button[Inside panel]")?.name).toBe("Inside panel");

  await app.press("role:button[Details]");
  expect(app.shows("role:region[Details]")).toBe(false);
  expect(app.shows("role:button[Inside panel]")).toBe(false);
  expect(app.accessibility("id:panel-btn")).toBeNull();
});
