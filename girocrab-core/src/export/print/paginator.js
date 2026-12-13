var flow=document.getElementById('flow'); if(!flow) return;
var st=document.createElement('style');
st.textContent='@page{size:'+W+'mm '+H+'mm;margin:0}.page{width:'+W+'mm;height:'+(H-1)+'mm}';
document.head.appendChild(st);
var blocks=[];
Array.prototype.slice.call(flow.children).forEach(function(el){
  var t=el.tagName==='SECTION'?el.querySelector('table.bookings'):null;
  if(t){
    var h2=el.querySelector('h2');
    var bal=el.querySelector('.period-balances');
    blocks.push({h2:h2,bal:bal,table:t,rows:Array.prototype.slice.call(t.tBodies[0].rows),
      after:Array.prototype.slice.call(el.children).filter(function(c){return c!==h2&&c!==bal&&c!==t;})});
  } else blocks.push({el:el});
});
var wm=flow.querySelector('img.watermark');
if(wm){wm.parentNode.removeChild(wm);blocks=blocks.filter(function(b){return b.el!==wm;});}
flow.parentNode.removeChild(flow);
document.body.className=BODYCLASS;
var pages=[],body;
function newPage(){var p=document.createElement('div');p.className='page';if(wm)p.appendChild(wm.cloneNode(false));body=document.createElement('div');body.className='page-body';p.appendChild(body);var f=document.createElement('div');f.className='page-footer';p.appendChild(f);document.body.appendChild(p);pages.push(p);}
function fits(){return body.scrollHeight<=body.clientHeight+1;}
function place(el){body.appendChild(el);if(!fits()&&body.childNodes.length>1){body.removeChild(el);newPage();body.appendChild(el);}}
function emptyTable(t){var c=t.cloneNode(false);if(t.tHead)c.appendChild(t.tHead.cloneNode(true));c.appendChild(document.createElement('tbody'));return c;}
function rowGroups(rows){var gs=[];for(var i=0;i<rows.length;i++){var g=[rows[i]];while(i+1<rows.length&&rows[i+1].className.indexOf('split-part')!==-1)g.push(rows[++i]);gs.push(g);}return gs;}
newPage();
blocks.forEach(function(b){
  if(b.el){place(b.el);return;}
  var t=emptyTable(b.table),lead=[],gs=rowGroups(b.rows);
  function placeRows(g){for(var j=0;j<g.length;j++){var r=g[j];t.tBodies[0].appendChild(r);if(!fits()&&t.tBodies[0].rows.length>1){t.tBodies[0].removeChild(r);newPage();t=emptyTable(b.table);body.appendChild(t);t.tBodies[0].appendChild(r);}}}
  if(b.h2){body.appendChild(b.h2);lead.push(b.h2);}
  if(b.bal){body.appendChild(b.bal);lead.push(b.bal);}
  body.appendChild(t);lead.push(t);
  if(gs.length){
    gs[0].forEach(function(r){t.tBodies[0].appendChild(r);});
    if(!fits()&&body.childNodes.length>lead.length){lead.forEach(function(n){body.removeChild(n);});newPage();lead.forEach(function(n){body.appendChild(n);});}
    if(!fits()&&gs[0].length>1){gs[0].forEach(function(r){t.tBodies[0].removeChild(r);});placeRows(gs[0]);}
  }
  for(var i=1;i<gs.length;i++){
    var g=gs[i];g.forEach(function(r){t.tBodies[0].appendChild(r);});
    if(!fits()&&t.tBodies[0].rows.length>g.length){g.forEach(function(r){t.tBodies[0].removeChild(r);});newPage();t=emptyTable(b.table);body.appendChild(t);g.forEach(function(r){t.tBodies[0].appendChild(r);});}
    if(!fits()&&g.length>1){g.forEach(function(r){t.tBodies[0].removeChild(r);});placeRows(g);}
  }
  b.after.forEach(place);
});
pages.forEach(function(p,i){
  var f=p.lastChild;
  var l=document.createElement('span');
  var m=document.createElement('span');
  var r=document.createElement('span');
  l.textContent=FOOTER;
  m.textContent=FOOTERMID;
  r.textContent=PAGEOF.replace('{p}',i+1).replace('{n}',pages.length);
  f.appendChild(l); if(FOOTERMID) f.appendChild(m); f.appendChild(r);
});
})();
