// 화면 없는 Chrome 으로 관리자 화면을 열어 구조를 뽑는다 (전환 기간 전용, tools/uidev/compare.py 가 부른다).
//   node dump.mjs <주소> <출력 파일> <Chrome 실행 파일> <빈 프로필 폴더> <각본 파일>
// 출력: 단계마다 data-testid 요소(태그·data-dot·단추 꺼짐·체크 여부·글), 탭 상태, 이름표 단 입력 칸(값·꺼짐·체크 여부·고를 값),
// 화면이 보낸 /api 호출, 콘솔 오류. 단계는 처음 하나와 각본의 동작(누름·고르기·입력·가운데 탭 고르기·글이나 이름표로 찾은
// 단추 누름·이름표로 찾은 체크 칸 누름)마다 하나다. 입력은 칸의 글을 모두 고른 뒤 쳐서 바꾼다.
import fs from "node:fs";
import puppeteer from "puppeteer-core";

const [url, out, chrome, profile, scenarioFile] = process.argv.slice(2);
const scenario = JSON.parse(fs.readFileSync(scenarioFile, "utf8"));
fs.mkdirSync(profile, { recursive: true });
// 동작 뒤 /api 호출이 이만큼 없으면 끝난 것으로 본다(동작 → 명령 → 다시 읽기가 이어 붙는다).
const API_IDLE_MS = 500;
const API_IDLE_TIMEOUT_MS = 60000;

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
  let inflight = 0;
  let lastActivity = Date.now();
  const isApi = (request) => new URL(request.url()).pathname.startsWith("/api/");
  page.on("request", (request) => {
    if (!isApi(request)) return;
    inflight += 1;
    lastActivity = Date.now();
    calls.push({ name: new URL(request.url()).pathname.slice(5), args: JSON.parse(request.postData() ?? "{}").args ?? [],
                 client: request.headers()["x-manager-client"] ?? null });
  });
  const settled = (request) => {
    if (!isApi(request)) return;
    inflight -= 1;
    lastActivity = Date.now();
  };
  page.on("requestfinished", settled);
  page.on("requestfailed", settled);
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error") errors.push(message.text()); });
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const apiIdle = async () => {
    const deadline = Date.now() + API_IDLE_TIMEOUT_MS;
    while (inflight > 0 || Date.now() - lastActivity < API_IDLE_MS) {
      if (Date.now() > deadline) throw new Error(`/api 호출이 ${API_IDLE_TIMEOUT_MS}ms 안에 끝나지 않았다`);
      await sleep(50);
    }
  };

  await page.goto(url, { waitUntil: "domcontentloaded" });
  await page.waitForSelector(scenario.wait_for, { timeout: 30000 });
  await apiIdle();
  await sleep(scenario.settle_ms);

  const elements = () => page.evaluate(() => [...document.querySelectorAll("[data-testid]")].map((el) => ({
    testid: el.getAttribute("data-testid"), tag: el.tagName.toLowerCase(), dot: el.getAttribute("data-dot"),
    disabled: "disabled" in el ? el.disabled : null,
    checked: el instanceof HTMLInputElement && el.type === "checkbox" ? el.checked : null,
    text: (el.textContent ?? "").replace(/\s+/g, " ").trim() })));
  const tabs = () => page.evaluate(() => [...document.querySelectorAll('[role="tab"]')].map((el) => ({
    text: el.textContent.trim(), selected: el.getAttribute("aria-selected"), state: el.getAttribute("data-state") })));
  const controls = () => page.evaluate(() => [...document.querySelectorAll("select[aria-label], input[aria-label]")]
    .map((el) => ({ label: el.getAttribute("aria-label"), tag: el.tagName.toLowerCase(), value: el.value,
                    disabled: el.disabled, checked: el.type === "checkbox" ? el.checked : null,
                    options: el.tagName === "SELECT" ? [...el.options].map((option) => `${option.value}=${option.text}`) : null })));
  const stage = async (name) => ({ name, elements: await elements(), tabs: await tabs(), controls: await controls() });

  // 각본의 대상 — 없거나 꺼져 있으면 끝낸다(꺼진 대상을 누르면 아무 일도 없이 다음 단계가 같은 그림으로 뽑힌다).
  const target = async (selector, label) => {
    const element = await page.$(selector);
    if (element === null) throw new Error(`각본의 요소가 없다: ${label}`);
    if (await element.evaluate((el) => el.disabled === true)) throw new Error(`각본의 대상이 꺼져 있다: ${label}`);
    return element;
  };

  const stages = [await stage("처음")];
  for (const step of scenario.steps) {
    let name;
    if (step.click !== undefined) {
      await (await target(`[data-testid="${step.click}"]`, step.click)).click();
      name = `${step.click} 누른 뒤`;
    } else if (step.select !== undefined) {
      const chosen = await (await target(`select[aria-label="${step.select}"]`, step.select)).select(step.value);
      if (chosen.length !== 1 || chosen[0] !== step.value) throw new Error(`각본의 값을 고르지 못했다: ${step.select}=${step.value}`);
      name = `${step.select} 에서 ${step.value} 고른 뒤`;
    } else if (step.type !== undefined) {
      // 칸의 글을 모두 고른 뒤 친다 — 처음 값이 있는 칸도 각본의 글로 바뀐다(빈 칸은 그냥 치는 것과 같다).
      const field = await target(`input[aria-label="${step.type}"]`, step.type);
      await field.evaluate((el) => el.select());
      await field.type(step.text);
      name = `${step.type} 에 입력한 뒤`;
    } else if (step.press !== undefined) {
      // data-testid 가 없는 단추는 글(공백을 접고 앞뒤를 뺀 것)이나 이름표(aria-label)로 찾는다 — 그런 단추가 하나여야 한다.
      // in 이 있으면 그 data-testid 요소(같은 글의 단추가 행마다 있는 표의 한 행) 안에서만 찾는다.
      const scope = step.in === undefined ? page : await target(`[data-testid="${step.in}"]`, step.in);
      const place = step.in === undefined ? "" : `${step.in} 의 `;
      const buttons = [];
      for (const handle of await scope.$$("button")) {
        if (await handle.evaluate((el, label) => el.textContent.replace(/\s+/g, " ").trim() === label
                                               || el.getAttribute("aria-label") === label, step.press)) {
          buttons.push(handle);
        }
      }
      if (buttons.length !== 1) throw new Error(`각본의 단추가 하나가 아니다: ${place}${step.press} (${buttons.length}개)`);
      if (await buttons[0].evaluate((el) => el.disabled === true)) throw new Error(`각본의 대상이 꺼져 있다: ${place}${step.press}`);
      await buttons[0].click();
      name = `${place}${step.press} 단추를 누른 뒤`;
    } else if (step.check !== undefined) {
      await (await target(`input[type="checkbox"][aria-label="${step.check}"]`, step.check)).click();
      name = `${step.check} 체크 칸을 누른 뒤`;
    } else if (step.tab !== undefined) {
      // 가운데 탭 단추는 data-testid 가 없어 글로 찾는다 — 그 글의 탭 단추가 하나여야 한다.
      const tabs = [];
      for (const handle of await page.$$('[role="tab"]')) {
        if (await handle.evaluate((el, label) => el.textContent.trim() === label, step.tab)) tabs.push(handle);
      }
      if (tabs.length !== 1) throw new Error(`각본의 탭이 하나가 아니다: ${step.tab} (${tabs.length}개)`);
      if (await tabs[0].evaluate((el) => el.disabled === true)) throw new Error(`각본의 대상이 꺼져 있다: ${step.tab}`);
      await tabs[0].click();
      name = `${step.tab} 탭을 고른 뒤`;
    } else {
      throw new Error(`각본의 동작을 모른다: ${JSON.stringify(step)}`);
    }
    // 동작 자체를 활동으로 친다 — 동작이 낸 /api 요청이 보이기 전에 기다림이 끝나지 않게 한다.
    lastActivity = Date.now();
    await apiIdle();
    await sleep(scenario.settle_ms);
    stages.push(await stage(name));
  }
  fs.writeFileSync(out, JSON.stringify({ url, stages, calls, errors }, null, 1));
} finally {
  await browser.close();
}
