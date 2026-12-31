// The overview video on the home page: YouTube's player replaces the cover only after a click, so nothing is sent to
// YouTube before. The cover is a link to the video: it works without this script and with Ctrl, Shift or Cmd.
(() => {
  document.querySelectorAll('a.video-cover[data-video]').forEach((cover) => cover.addEventListener('click', (event) => {
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    const player = document.createElement('iframe');
    const lang = document.documentElement.lang;
    player.className = 'video-player';
    player.title = cover.querySelector('img').alt;
    player.allow = 'autoplay; encrypted-media; fullscreen; picture-in-picture';
    player.allowFullscreen = true;
    // The site sends no referrer; YouTube refuses to play an embedded video without the name of the site.
    player.referrerPolicy = 'strict-origin-when-cross-origin';
    player.src = `https://www.youtube-nocookie.com/embed/${cover.dataset.video}?autoplay=1&rel=0&playsinline=1&hl=${encodeURIComponent(lang)}`;
    cover.replaceWith(player);
    player.focus();
  }));
})();
