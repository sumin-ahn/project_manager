// 화면 없는 Chrome 으로 관리자 화면을 열어 구조를 뽑는다 (전환 기간 전용, tools/uidev/compare.py 가 부른다).
//   node dump.mjs <주소> <출력 파일> <Chrome 실행 파일> <빈 프로필 폴더> <각본 파일>
// 출력: data-testid 요소(태그·data-dot·글), 탭 상태, 각본의 누름마다 같은 값, 화면이 보낸 /api 호출, 콘솔 오류.
import fs from "node:fs";
import puppeteer from "puppeteer-core";

const [url, out, chrome, profile, scenarioFile] = process.argv.slice(2);
const scenario = JSON.parse(fs.readFileSync(scenarioFile, "utf8"));
fs.mkdirSync(profile, { recursive: true });

const env = { ...process.env };
delete env.DISPLAY;
delete env.WAYLAND_DISPLAY;
const browser = await puppeteer.launch({
  executablePath: chrome,
  headless: true,
  userDataDir: profile,
  env,
  args: ["--no-first-run", "--no-default-browser-check", "--disable-gpu", "--disable-extensions", "--disable-sync"],
});
try {
  const page = await browser.newPage();
  const calls = [];
  page.on("request", (request) => {
    const path = new URL(request.url()).pathname;
    if (path.startsWith("/api/")) {
      calls.push({ name: path.slice(5), args: JSON.parse(request.postData() ?? "{}").args ?? [],
                   client: request.headers()["x-manager-client"] ?? null });
    }
  });
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error") errors.push(message.text()); });

  await page.goto(url, { waitUntil: "domcontentloaded" });
  await page.waitForSelector(scenario.wait_for, { timeout: 30000 });
  await new Promise((resolve) => setTimeout(resolve, scenario.settle_ms));

  // 범위 밖 요소(뒤 티켓 몫)는 빼고, 남은 요소의 글에서도 그 자손을 뺀다.
  const elements = () => page.evaluate((pattern) => {
    const skip = new RegExp(pattern);
    const outside = (el) => skip.test(el.getAttribute("data-testid"));
    return [...document.querySelectorAll("[data-testid]")].filter((el) => !outside(el)).map((el) => {
      const copy = el.cloneNode(true);
      copy.querySelectorAll("[data-testid]").forEach((child) => { if (outside(child)) child.remove(); });
      return { testid: el.getAttribute("data-testid"), tag: el.tagName.toLowerCase(),
               dot: el.getAttribute("data-dot"), text: (copy.textContent ?? "").replace(/\s+/g, " ").trim() };
    });
  }, scenario.out_of_scope);
  const tabs = () => page.evaluate(() => [...document.querySelectorAll('[role="tab"]')].map((el) => ({
    text: el.textContent.trim(), selected: el.getAttribute("aria-selected"), state: el.getAttribute("data-state") })));

  const stages = [{ name: "처음", elements: await elements(), tabs: await tabs() }];
  for (const testid of scenario.clicks) {
    const element = await page.$(`[data-testid="${testid}"]`);
    if (element === null) throw new Error(`각본의 요소가 없다: ${testid}`);
    await element.click();
    await new Promise((resolve) => setTimeout(resolve, scenario.settle_ms));
    stages.push({ name: `${testid} 누른 뒤`, elements: await elements(), tabs: await tabs() });
  }
  fs.writeFileSync(out, JSON.stringify({ url, stages, calls, errors }, null, 1));
} finally {
  await browser.close();
}
