// The page that plays the audio. It lives as long as a tab is being
// processed; the background script creates and closes it.
import { VenueAudio } from "./audio.js";
import { normalize } from "./settings.js";

let audio = null;
let tabId = null;

async function start(message) {
  await stop();
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: {
      mandatory: {
        chromeMediaSource: "tab",
        chromeMediaSourceId: message.streamId,
      },
    },
    video: false,
  });
  tabId = message.tabId;
  audio = new VenueAudio(stream, normalize(message.settings));
  const track = stream.getAudioTracks()[0];
  if (track) {
    track.addEventListener("ended", () => {
      // The tab is gone or the capture was taken away.
      stop().then(() =>
        chrome.runtime.sendMessage({ target: "background", type: "ended" }).catch(() => {}),
      );
    });
  }
  try {
    await audio.start();
  } catch (error) {
    await stop();
    throw error;
  }
}

async function stop() {
  const old = audio;
  audio = null;
  tabId = null;
  if (old) await old.close();
}

function status() {
  if (!audio) return { running: false, tabId: null };
  return { ...audio.status(), tabId };
}

async function handle(message) {
  switch (message.type) {
    case "start":
      await start(message);
      return status();
    case "stop":
      await stop();
      return status();
    case "settings":
      if (audio) audio.apply(normalize(message.settings), 150);
      return status();
    case "bypass":
      if (audio) audio.setBypass(message.on);
      return status();
    case "status":
      return status();
    default:
      throw new Error(`unknown message '${message.type}'`);
  }
}

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message?.target !== "offscreen") return false;
  handle(message).then(sendResponse, (error) =>
    sendResponse({ running: !!audio, tabId, error: String(error?.message || error) }),
  );
  return true;
});
