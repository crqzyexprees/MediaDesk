(async () => {
 const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
 function roots(root, list = []) {
   list.push(root);
   for (const el of root.querySelectorAll('*')) {
     const child = el.shadowRoot || (el.localName === 'iframe' ? el.contentDocument : null);
     if (child) roots(child, list);
   }
   return list;
 }
 const find = selector => roots(document).map(root => root.querySelector(selector)).find(Boolean);
 let clicked = false;
 let video;
 for (let attempts=0; attempts<20; attempts++) {
   video = find('video');
   if (!clicked) {
     const control = find('button[aria-label="Play"], [role="button"][aria-label="Play"], button[title="Play"], .jw-icon-display[aria-label="Play"], .vjs-big-play-button, #play-now[role="button"]');
     if (control && control.getClientRects().length) { if (video) video.muted=true; control.click(); clicked = true; }
   }
   if (video?.readyState >= 2) break;
   await delay(250);
 }
 if (!video) throw Error('No accessible video. Embedded frames: ' + document.querySelectorAll('iframe').length + '. Page: ' + document.title);
 video.muted = true;
 const played = await Promise.race([video.play().then(()=> true, e => e.name), delay(5000).then(()=> 'timeout')]);
 if (played !== true) throw Error('Playback did not start: ' + played + ', ready=' + video.readyState + ', network=' + video.networkState);
 const start = video.currentTime;
 await delay(1200);
 if (video.currentTime < start + 0.25) throw Error('Playback clock did not advance');
 if (!Number.isFinite(video.duration) || video.duration < 6 || !video.seekable.length) throw Error('Playback started, but no usable seek range');
 const target = Math.min(video.duration - 2, start + 5);
 video.currentTime = target;
 await delay(1000);
 if (video.seeking || video.currentTime < target - 0.2) throw Error('Seeking did not complete');
 video.pause();
 return [{id:'playback-probe',title:document.title || 'Playback verified',url:location.href}];
})()
