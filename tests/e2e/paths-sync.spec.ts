import { expect, test } from "@playwright/test";

test.use({ userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)" });

test("路径页展示同步状态、支持单条同步、开启自动同步并解决冲突", async ({ page }) => {
  await page.goto("/#/paths");

  const main = page.locator("main");
  const detail = page.locator("aside");
  const row = (title: string) => main.locator('[role="button"]').filter({ hasText: title });

  // 1) 初始状态徽章与自动同步标记可见
  await expect(row("VS Code 的设置和快捷键")).toContainText("已同步", { timeout: 15000 });
  await expect(row("VS Code 的设置和快捷键")).toContainText("自动同步");
  await expect(row(".zshrc")).toContainText("有改动");
  await expect(row("Neovim 配置")).toContainText("有更新");
  await expect(row("刀路文件备份")).toContainText("冲突");

  // 2) 选中“有改动”的 .zshrc -> 推送同步 -> 变成“已同步”，并开启自动同步
  await row(".zshrc").click();
  await expect(detail.getByRole("button", { name: "同步到仓库" })).toBeVisible();
  await detail.getByRole("button", { name: "同步到仓库" }).click();
  await expect(row(".zshrc")).toContainText("已同步");

  const autoSwitch = detail.getByRole("switch", { name: "自动同步" });
  await expect(autoSwitch).toHaveAttribute("aria-checked", "false");
  await autoSwitch.click();
  await expect(autoSwitch).toHaveAttribute("aria-checked", "true");
  await expect(row(".zshrc")).toContainText("自动同步");

  // 3) 选中“有更新”的 Neovim 配置 -> 拉取最新版本 -> 变成“已同步”
  await row("Neovim 配置").click();
  await expect(detail.getByRole("button", { name: "拉取最新版本" })).toBeVisible();
  await detail.getByRole("button", { name: "拉取最新版本" }).click();
  await expect(row("Neovim 配置")).toContainText("已同步");

  // 4) 选中“冲突”的刀路文件备份 -> 打开冲突解决弹窗 -> 验证冲突文件与三种策略 -> 智能合并
  await row("刀路文件备份").click();
  await detail.getByRole("button", { name: "解决冲突…" }).click();
  const dialog = page.getByRole("dialog", { name: /解决同步冲突/ });
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText("Mach3_Arcs_mm.pp");
  await expect(dialog.getByRole("button", { name: /智能合并（推荐）/ })).toBeVisible();
  await expect(dialog.getByRole("button", { name: /以仓库为准/ })).toBeVisible();
  await expect(dialog.getByRole("button", { name: /以本机为准/ })).toBeVisible();

  await dialog.getByRole("button", { name: /智能合并（推荐）/ }).click();
  await expect(dialog).toBeHidden();
  await expect(row("刀路文件备份")).toContainText("已同步");

  // 5) 跨系统路径：Typora 初始只配了 Windows，在 macOS 预览里显示“未配本系统”，绑定 macOS 路径后激活
  await expect(row("Typora 主题（Windows 上用）")).toContainText("未配本系统");
  await row("Typora 主题（Windows 上用）").click();
  await expect(detail.getByText("跨系统路径")).toBeVisible();
  await detail.getByRole("button", { name: "输入当前系统路径…" }).click();
  const promptDialog = page.getByRole("dialog", { name: /设置 macOS 路径/ });
  await expect(promptDialog).toBeVisible();
  await promptDialog.getByRole("textbox").fill("~/Library/Application Support/abnerworks.Typora/themes");
  await promptDialog.getByRole("button", { name: "确定" }).click();
  await expect(promptDialog).toBeHidden();
  await expect(row("Typora 主题（Windows 上用）")).not.toContainText("未配本系统");
  await expect(detail).toContainText("~/Library/Application Support/abnerworks.Typora/themes");
});
