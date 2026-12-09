// MusicalWallpapers content script.
// Reports HTML5 media state to the extension background. It does not read
// pixels, canvas data, or encrypted media.

function musicalWallpapersScan() {
  const videos = Array.from(document.querySelectorAll("video"));
  const audible = videos.find((video) => !video.paused && video.readyState >= 2) || videos[0];
  if (!audible) {
    return { kind: "none", title: document.title || "", page_url: location.href, current_src: "", paused: true, current_time_ms: 0, video_width: 0, video_height: 0, poster: "" };
  }
  const hasPicture = audible.videoWidth > 0 && audible.videoHeight > 0;
  return {
    kind: hasPicture ? "video" : "audio",
    title: document.title || "",
    page_url: location.href,
    current_src: audible.currentSrc || "",
    paused: !!audible.paused,
    current_time_ms: Math.round((audible.currentTime || 0) * 1000),
    video_width: audible.videoWidth || 0,
    video_height: audible.videoHeight || 0,
    poster: audible.poster || ""
  };
}

function musicalWallpapersPost() {
  chrome.runtime.sendMessage(musicalWallpapersScan());
}

musicalWallpapersPost();
setInterval(musicalWallpapersPost, 1000);
document.addEventListener("play", musicalWallpapersPost, true);
document.addEventListener("pause", musicalWallpapersPost, true);

chrome.runtime.onMessage.addListener((message) => {
  if (!message || typeof message.hold !== "boolean") {
    return;
  }
  for (const video of document.querySelectorAll("video")) {
    if (message.hold) {
      video.pause();
    } else {
      const play = video.play();
      if (play && typeof play.catch === "function") {
        play.catch(() => {});
      }
    }
  }
});
