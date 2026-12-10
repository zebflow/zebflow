var ok=/^[a-z][a-z0-9_]{0,39}$/;
function ev(el){var g=window.gtag,n=el.getAttribute('data-track'),p={};if(typeof g!=='function'||!ok.test(n))return;
for(var i=0;i<el.attributes.length;i++){var a=el.attributes[i],k=a.name;if(k.indexOf('data-track-')!==0)continue;k=k.slice(11);if(k!=='on'&&ok.test(k))p[k]=String(a.value).slice(0,100)}
g('event',n,p)}
document.addEventListener('click',function(e){var t=e.target;if(!t)return;if(t.nodeType!==1)t=t.parentElement;
var el=t&&t.closest?t.closest('[data-track]'):null;if(!el||el.getAttribute('data-track-on')==='view')return;ev(el)},{capture:true,passive:true});
if(typeof IntersectionObserver!=='function')return;
var io=new IntersectionObserver(function(es){for(var i=0;i<es.length;i++){if(es[i].isIntersecting){io.unobserve(es[i].target);ev(es[i].target)}}},{threshold:0.5});
var seen=typeof WeakSet==='function'?new WeakSet():null;
function scan(){var l=document.querySelectorAll('[data-track][data-track-on="view"]');
for(var i=0;i<l.length;i++){var el=l[i];if(seen){if(seen.has(el))continue;seen.add(el)}else{if(el.__zfTrack)continue;el.__zfTrack=1}io.observe(el)}}
function start(){scan();if(typeof MutationObserver==='function'&&document.body)new MutationObserver(scan).observe(document.body,{childList:true,subtree:true})}
if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',start);else start();
