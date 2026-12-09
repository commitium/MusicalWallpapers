// Forwards playback metadata to the MusicalWallpapers native host.
// The host talks to the daemon over its Unix socket. No frame bytes are sent.
// When the daemon is downloading, it asks the page to pause. When the file is
// ready, it asks the page to play again so the wallpaper and the video match.

let port = null;

function connect() {
  if (port) {
    return;
  }
  try {
    port = chrome.runtime.connectNative("com.commitium.musicalwallpapers");
    port.onMessage.addListener((message) => {
      if (!message || typeof message.hold !== "boolean") {
        return;
      }
      chrome.tabs.query({}, (tabs) => {
        for (const tab of tabs) {
          if (tab.id !== undefined) {
            chrome.tabs.sendMessage(tab.id, message);
          }
        }
      });
    });
    port.onDisconnect.addListener(() => {
      port = null;
    });
  } catch (err) {
    port = null;
  }
}

chrome.runtime.onMessage.addListener((message) => {
  if (!message || !message.kind) {
    return;
  }
  connect();
  if (port) {
    port.postMessage(message);
  }
});
