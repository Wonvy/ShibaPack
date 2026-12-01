import { expect, test, type Page } from "@playwright/test";

test.use({ userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)" });

function contrast(color: string, backdrop: string) {
  const luminance = (rgb: string) => rgb.match(/[\d.]+/g)!.slice(0, 3).map(Number).reduce((sum, channel, index) => {
    const srgb = channel / 255;
    const linear = srgb <= 0.04045 ? srgb / 12.92 : ((srgb + 0.055) / 1.055) ** 2.4;
    return sum + linear * [0.2126, 0.7152, 0.0722][index];
  }, 0);
  const front = luminance(color);
  const back = luminance(backdrop);
  return (Math.max(front, back) + 0.05) / (Math.min(front, back) + 0.05);
}

async function savedAccent(page: Page) {
  return page.evaluate(async () => {
    const moduleUrl = new URL("/src/lib/api.ts", location.origin).href;
    const { api } = await import(moduleUrl) as typeof import("../../src/lib/api");
    return (await api.getLibrary()).settings.accent;
  });
}

test("主题色板按窗口宽度排版，预览和保存自定义颜色，并可恢复晴空蓝", async ({ page }) => {
  await page.goto("/#/library");
  await page.getByRole("button", { name: "设置", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "设置" });
  const palette = settings.getByRole("group", { name: "主题强调色" });
  const choices = palette.getByRole("button");
  const sky = palette.getByRole("button", { name: "晴空蓝" });
  const hex = settings.getByRole("textbox", { name: "自定义 HEX 颜色" });
  const root = page.locator("html");
  const columns = () => palette.evaluate((grid) => getComputedStyle(grid).gridTemplateColumns.split(" ").length);

  await expect(root).toHaveAttribute("data-theme", "paper");
  await expect(sky).toHaveAttribute("aria-pressed", "true");
  await expect(choices).toHaveCount(9);
  await expect.poll(columns).toBe(5);
  expect(await choices.evaluateAll((buttons) => buttons.map((button) => (button as HTMLButtonElement).title.split(" · ")[1]))).toEqual([
    "#5E6AD2", "#4F46E5", "#7C3AED", "#0284C7", "#059669", "#F59E0B", "#EA580C", "#E11D48", "#52525B",
  ]);

  await page.setViewportSize({ width: 560, height: 640 });
  await expect.poll(columns).toBe(3);
  await expect(palette.getByRole("button", { name: "墨灰" })).toBeVisible();

  await hex.fill("#abc");
  await expect(root).toHaveCSS("--accent", "#aabbcc");
  expect(await savedAccent(page)).toBe("sky");
  await hex.fill("#abcdefg");
  await expect(hex).toHaveAttribute("aria-invalid", "true");
  await expect(root).toHaveCSS("--accent", "#0284c7");
  await hex.fill("#abcdef");
  await hex.press("Enter");
  await expect(hex).toHaveValue("#ABCDEF");
  await expect.poll(() => savedAccent(page)).toBe("#abcdef");

  const picker = settings.getByLabel("拾取自定义颜色", { exact: true });
  await picker.evaluate((input: HTMLInputElement) => {
    input.value = "#587567";
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await expect(hex).toHaveValue("#587567");
  await expect(root).toHaveCSS("--accent", "#587567");
  expect(await savedAccent(page)).toBe("#abcdef");
  await picker.dispatchEvent("change");
  await expect.poll(() => savedAccent(page)).toBe("#587567");

  await hex.fill("#bca");
  await settings.getByRole("button", { name: "恢复默认" }).click();
  await expect(sky).toHaveAttribute("aria-pressed", "true");
  await expect(hex).toHaveValue("#0284C7");
  await expect(root).toHaveCSS("--accent", "#0284c7");
  await expect.poll(() => savedAccent(page)).toBe("sky");
});

test("清理页文字、复选框和窗口标志在各主题下清晰可见", async ({ page }) => {
  await page.goto("/#/cleanup");
  const row = page.locator('[data-nav="item:system.temp"]');
  const checkbox = row.getByRole("checkbox");
  const unchecked = page.locator('[data-nav="item:system.crash-reports"]').getByRole("checkbox");
  const mixed = page.getByRole("checkbox", { name: "全选", exact: true });
  const action = page.locator("main").getByRole("button", { name: "清理", exact: true });
  const logo = page.locator('header svg[viewBox="0 0 1024 1024"]');
  const hint = row.getByText(/程序运行时放在临时文件夹里的文件/);
  await expect(row).toBeVisible({ timeout: 15000 });
  await expect(action).toBeEnabled();
  await expect(checkbox).toHaveAttribute("aria-checked", "true");
  await expect(unchecked).toHaveAttribute("aria-checked", "false");
  await expect(mixed).toHaveAttribute("aria-checked", "mixed");
  await expect(action).toHaveCSS("color", "rgb(255, 255, 255)");
  await expect(checkbox.locator("svg")).toHaveCSS("color", "rgb(255, 255, 255)");
  await expect(mixed.locator("svg")).toHaveCSS("color", "rgb(255, 255, 255)");
  await expect(logo.locator("g")).toHaveCSS("stroke", "rgb(255, 255, 255)");

  for (const [theme, accent] of [["paper", "sky"], ["light", "amber"], ["dark", "#07070b"], ["paper", "#fdfcf3"]] as const) {
    await page.evaluate(async ({ theme, accent }) => {
      const moduleUrl = new URL("/src/lib/theme.ts", location.origin).href;
      const { applyTheme } = await import(moduleUrl) as typeof import("../../src/lib/theme");
      applyTheme({ theme, paperTheme: false, accent });
    }, { theme, accent });

    await expect.poll(() => action.evaluate((button) => {
      const style = getComputedStyle(button);
      return [style.color, style.backgroundColor];
    }).then(([ink, fill]) => contrast(ink, fill))).toBeGreaterThanOrEqual(4.5);
    await expect.poll(() => checkbox.evaluate((button) => [getComputedStyle(button).color, getComputedStyle(button).backgroundColor])
      .then(([ink, fill]) => contrast(ink, fill))).toBeGreaterThanOrEqual(3);
    const [stroke, logoFill] = await logo.evaluate((svg) => [getComputedStyle(svg.querySelector("g")!).stroke, getComputedStyle(svg.querySelector("rect")!).fill]);
    expect(contrast(stroke, logoFill)).toBeGreaterThanOrEqual(3);
    expect(await hint.evaluate((element) => [getComputedStyle(element).color, getComputedStyle(document.body).backgroundColor])
      .then(([ink, surface]) => contrast(ink, surface))).toBeGreaterThanOrEqual(4.5);

    await expect.poll(() => unchecked.evaluate((button) => {
      const style = getComputedStyle(button);
      return [style.borderTopColor, style.backgroundColor];
    }).then(([border, surface]) => contrast(border, surface))).toBeGreaterThanOrEqual(3);
  }
});
