// Injected into every document of Mono's Spotify WebView. Inside Spotify's
// embed iframe it applies Mono's volume (the Embed API has no volume control)
// to the media elements Spotify plays through.
(() => {
  if (location.host !== 'open.spotify.com' || window.top === window) return;
  let vol = 1;
  const apply = (m) => {
    try {
      if (m && Math.abs(m.volume - vol) > 0.001) {
        m.volume = vol;
        window.top.postMessage({ monoLog: 'volume ' + vol.toFixed(3) + ' -> <' + m.tagName.toLowerCase() + '>' }, '*');
      }
    } catch (_) {}
  };
  const known = new Set();
  const track = (m) => { known.add(m); apply(m); };
  window.addEventListener('message', (e) => {
    if (e.data && typeof e.data.monoVolume === 'number') {
      vol = Math.min(1, Math.max(0, e.data.monoVolume));
      known.forEach(apply);
      document.querySelectorAll('audio,video').forEach(track);
    }
  });
  for (const ev of ['play', 'playing', 'volumechange', 'loadedmetadata']) {
    document.addEventListener(ev, (e) => track(e.target), true);
  }
  // Elements that never enter the DOM still go through play().
  const play = HTMLMediaElement.prototype.play;
  HTMLMediaElement.prototype.play = function () { track(this); return play.apply(this, arguments); };
})();
