function(t,h){h=String(h||'').toLowerCase();if(h.charAt(0)==='['&&h.charAt(h.length-1)===']')h=h.slice(1,-1);
if(!h||h==='localhost'||h==='127.0.0.1'||h==='::1'||/\.localhost$/.test(h)||/(^|\.)internal$/.test(h))return '';
var m=t.h||{},own=function(k){return Object.prototype.hasOwnProperty.call(m,k)};if(own(h))return m[h];
var p=h.split('.');for(var i=1;i<p.length-1;i++){var w='*.'+p.slice(i).join('.');if(own(w))return m[w]}return t.d||''}
