import { spawn } from "node:child_process";
import { resolve } from "node:path";
import { chromium } from "playwright";
import { test } from "node:test";

async function reader(t) {
  const server = spawn(resolve(process.env.SERVER), [], { stdio: "inherit" });
  t.after(() => server.kill());
  const browser = await chromium.launch();
  t.after(() => browser.close());
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  const url = "http://127.0.0.1:3000";
  await t.waitFor(async () => (await fetch(url)).ok, { timeout: 10000 });
  await page.goto(url);
  return page;
}

test("lock a reading in only the selected sentence", async (t) => {
  const page = await reader(t);
  await page.fill("textarea", "我想睡觉。我想睡觉。");
  await page.click("form button");
  await page.locator("output button").nth(3).click();
  await page.getByRole("button", { name: "jué", exact: true }).click();
  await page
    .locator("output button.changed.locked", { hasText: "jué" })
    .waitFor();
  await page
    .locator("output button")
    .nth(7)
    .locator("rt", { hasText: "jiào" })
    .waitFor();
  await page.getByText("Unlock", { exact: true }).click();
  await page
    .locator("output button.changed:not(.locked)", { hasText: "jiào" })
    .waitFor();
});

test("rerank around a character and retain a separate phrase lock", async (t) => {
  const page = await reader(t);
  await page.selectOption("select", "/hanzi");
  await page.fill("textarea", "shui jiao shui jiao! shui jiao");
  await page.click("form button");
  const units = page.locator("output button");
  const choose = (name) =>
    page.locator("section").getByRole("button", { name, exact: true }).click();
  await units.nth(0).click();
  await choose("水");
  await page
    .locator("output .changed:not(.locked)", { hasText: "饺" })
    .waitFor();
  await units.nth(2).click();
  await choose("Extend phrase");
  await choose("水饺");
  await page.locator("output .locked").nth(2).waitFor();
  await units.nth(0).click();
  await page
    .locator('output [aria-pressed="true"]')
    .first()
    .filter({ hasText: "水" })
    .waitFor();
  await t.waitFor(
    async () => (await units.nth(0).getAttribute("aria-pressed")) === "true",
  );
  await choose("Unlock");
  await page.getByText("睡觉水饺! 睡觉", { exact: true }).waitFor();
  await page.locator("output .locked").nth(1).waitFor();
});
