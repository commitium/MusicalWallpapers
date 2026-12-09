// Forwards playback metadata to the MusicalWallpapers native host.
// The host talks to the daemon over its Unix socket. No frame bytes are sent.

let port = null;

function connect() {
  if (port) {
    return;
  }
  try {
    port = chrome.runtime.connectNative("com.commitium.musicalwallpapers");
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
