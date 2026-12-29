// The background script: creates the page that plays the audio when a tab is
// switched on, closes it when the tab is switched off or goes away, and shows
// "ON" on the toolbar button.
import { load, save, normalize } from "./settings.js";

const OFFSCREEN = "offscreen.html";

async function hasOffscreen() {
  const contexts = await chrome.runtime.getContexts({
    contextTypes: ["OFFSCREEN_DOCUMENT"],
  });
  return contexts.length > 0;
}

let creating = null;

async function ensureOffscreen() {
  if (await hasOffscreen()) return;
  if (!creating) {
    creating = chrome.offscreen
      .createDocument({
        url: OFFSCREEN,
        reasons: ["USER_MEDIA"],
        justification: "Plays the sound of the tab through the simulated venue.",
      })
      .finally(() => {
        creating = null;
      });
  }
  await creating;
}

async function closeOffscreen() {
  if (await hasOffscreen()) {
    await chrome.offscreen.closeDocument().catch(() => {});
  }
}

async function toOffscreen(message) {
  return chrome.runtime.sendMessage({ ...message, target: "offscreen" });
}

async function setActive(tabId) {
  await chrome.storage.session.set({ activeTabId: tabId });
  await chrome.action.setBadgeBackgroundColor({ color: "#000000" });
  if (chrome.action.setBadgeTextColor) {
    await chrome.action.setBadgeTextColor({ color: "#ffffff" });
  }
  await chrome.action.setBadgeText({ text: tabId == null ? "" : "ON" });
}

async function activeTabId() {
  const { activeTabId } = await chrome.storage.session.get("activeTabId");
  return activeTabId ?? null;
}

// Order saves and deliveries together. Starting capture may take a long
// time, so settings can still be saved while getUserMedia is outstanding.
let changes = Promise.resolve();

function syncSettings(settings) {
  const action = changes.then(async () => {
    if (settings) await save(normalize(settings));
    if (await hasOffscreen()) {
      await toOffscreen({ type: "settings", settings: await load() });
    }
    return { saved: true };
  });
  changes = action.catch(() => {});
  return action;
}

async function start(tabId, streamId, settings) {
  if (settings) await syncSettings(settings);
  await ensureOffscreen();
  await changes;
  const status = await toOffscreen({ type: "start", tabId, streamId, settings: await load() });
  if (!status || !status.running) {
    await setActive(null);
    await closeOffscreen();
    return status || { running: false, error: "the audio page did not answer" };
  }
  // A change during capture may have reached an empty audio page.
  await syncSettings();
  await setActive(tabId);
  return status;
}

async function stop() {
  if (await hasOffscreen()) {
    await toOffscreen({ type: "stop" }).catch(() => {});
  }
  await closeOffscreen();
  await setActive(null);
  return { running: false, tabId: null };
}

async function status() {
  if (!(await hasOffscreen())) {
    if ((await activeTabId()) != null) await setActive(null);
    return { running: false, tabId: null };
  }
  const answer = await toOffscreen({ type: "status" }).catch(() => null);
  return answer || { running: false, tabId: null };
}

async function handle(message) {
  switch (message.type) {
    case "start":
      return start(message.tabId, message.streamId, message.settings);
    case "settings":
      return syncSettings(message.settings);
    case "stop":
      return stop();
    case "status":
      return status();
    case "ended":
      await closeOffscreen();
      await setActive(null);
      return { running: false, tabId: null };
    default:
      throw new Error(`unknown message '${message.type}'`);
  }
}

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message?.target !== "background") return false;
  handle(message).then(sendResponse, (error) =>
    sendResponse({ running: false, error: String(error?.message || error) }),
  );
  return true;
});

chrome.tabs.onRemoved.addListener(async (tabId) => {
  if (tabId === (await activeTabId())) await stop();
});

// The keyboard shortcut: on for the tab in front, off if it is on there.
chrome.commands.onCommand.addListener(async (command, tab) => {
  if (command !== "toggle" || !tab?.id) return;
  try {
    const now = await status();
    if (now.running && now.tabId === tab.id) {
      await stop();
      return;
    }
    if (now.running) await stop();
    const streamId = await chrome.tabCapture.getMediaStreamId({ targetTabId: tab.id });
    await start(tab.id, streamId);
  } catch (error) {
    console.warn("livehall:", error);
  }
});

chrome.runtime.onStartup.addListener(() => setActive(null));
chrome.runtime.onInstalled.addListener(() => setActive(null));
