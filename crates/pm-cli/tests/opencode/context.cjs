// 플러그인 setup 이 받는 컨텍스트 대역과 훅·이벤트 모양(OpenCode 2.3.x): tool `execute.before` 이벤트
// { tool, sessionID, agent, messageID, id, input }, session `prompt` 이벤트 { sessionID, messageID, prompt: { text }, delivery },
// session `context` 이벤트 { sessionID, agent, model: { providerID, id }, system: [{ type, text }] }, 버스 이벤트
// { type, data: { sessionID, ... } }, 세션 조회 session.get({ sessionID }) -> Session(자식이면 parentID).
// `synthetic` 은 대화에 남긴 글의 기록이고, `emit` 은 구독한 쪽에 이벤트를 보낸다.
function fakeContext({directory = process.cwd(), sessions = {}, get = null} = {}) {
  const hooks = {tool: {}, session: {}};
  const subscriptions = [];
  const synthetic = [];
  const queue = [];
  let wake = () => {};
  const received = async function* () {
    for (;;) {
      while (queue.length) yield queue.shift();
      await new Promise((resolve) => { wake = resolve; });
    }
  };
  const ctx = {
    location: {directory},
    session: {
      get: get || (async ({sessionID}) => ({id: sessionID, ...(sessions[sessionID] || {})})),
      synthetic: async (value) => { synthetic.push(value); },
      hook: async (name, callback) => { hooks.session[name] = callback; return {dispose: async () => {}}; },
    },
    tool: {hook: async (name, callback) => { hooks.tool[name] = callback; return {dispose: async () => {}}; }},
    event: {subscribe: (options) => { subscriptions.push(options); return received(); }},
  };
  return {ctx, hooks, subscriptions, synthetic, emit: (value) => { queue.push(value); wake(); }};
}

async function setupPlugin(plugin, options) {
  const fake = fakeContext(options);
  await plugin.setup(fake.ctx);
  return fake.hooks;
}

const toolEvent = (tool, sessionID, input) => ({tool, sessionID, agent: "build", messageID: "msg", id: "call", input});
const promptEvent = (sessionID, text) => ({sessionID, messageID: "msg", prompt: {text}, delivery: "steer"});
const contextEvent = (sessionID, id = "fixture-model", providerID = "ollama") => (
  {sessionID, agent: "build", model: {providerID, id}, system: []});
const systemTexts = (event) => event.system.map((part) => part.text);
const stepEnded = (sessionID, tokens) => ({type: "session.step.ended", data: {sessionID, tokens}});
const compactionEnded = (sessionID) => ({type: "session.compaction.ended", data: {sessionID}});

// 모델 호출 앞의 훅이 넣은 시스템 문구.
async function deliver(hooks, sessionID) {
  const event = contextEvent(sessionID);
  await hooks.context(event);
  for (const part of event.system) {
    if (part.type !== "text") throw new Error(`시스템 문구 조각 형식 ${part.type}`);
  }
  return systemTexts(event);
}

// 도구 호출 한 번의 결과: 실행됨, 막힘 글.
async function attempt(before, sessionID, tool, input) {
  try {
    await before(toolEvent(tool, sessionID, input));
    return {ran: true, error: null};
  } catch (error) {
    return {ran: false, error: error.message};
  }
}

module.exports = {
  attempt, compactionEnded, contextEvent, deliver, fakeContext, promptEvent, setupPlugin, stepEnded, systemTexts, toolEvent,
};
