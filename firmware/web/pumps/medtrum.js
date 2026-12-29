(function(){

const PATCH_STATES = {
  0:'none',1:'idle',2:'filled',3:'priming',4:'primed',5:'ejecting',6:'ejected',
  32:'active',33:'active (alt)',64:'suspended (low BG)',65:'suspended (low BG)',
  66:'suspended (auto)',67:'suspended (hourly max)',68:'suspended (daily max)',
  69:'suspended',70:'paused',96:'occlusion',97:'expired',98:'reservoir empty',
  99:'patch fault',100:'patch fault 2',101:'base fault',102:'battery empty',
  103:'no calibration',128:'stopped'
};
const PATCH_FAULTS = [[96,'Occlusion'],[97,'Expired'],[98,'Reservoir empty'],[99,'Patch fault'],
  [100,'Patch fault 2'],[101,'Base fault'],[102,'Battery empty'],[103,'No calibration']];
const PATCH_PRIME = {2:'ready to prime',3:'priming',4:'primed',32:'primed, active',33:'primed, active'};
const $ = id=>document.getElementById('m'+id);
const hex = n=>'0x'+n.toString(16).toUpperCase().padStart(2,'0');
const stateName = s=>PATCH_STATES[s] || ('state '+s);
const faultName = c=>{ const f=PATCH_FAULTS.find(f=>f[0]===c); return f ? f[1] : 'unknown'; };
const isFault = s=>PATCH_FAULTS.some(f=>f[0]===s);
let last = {}, edited = {};

/* A QR code, versions 1-3, error correction M, byte mode: enough for a base serial.
   Returns the module grid (true = dark), or null if the text does not fit (42 bytes). */
function qrGrid(text, forceMask){
  const data = new TextEncoder().encode(text);
  const VER = [null,[16,10],[28,16],[44,26]]; /* [data, error-correction] codewords, one block */
  let v = 1; while(v<=3 && 12+data.length*8 > VER[v][0]*8) v++;
  if(v>3) return null;
  const [nd, ne] = VER[v], n = 17+4*v;

  const bits = [], put = (val,len)=>{ for(let i=len-1;i>=0;i--) bits.push(val>>>i&1); };
  put(4,4); put(data.length,8); data.forEach(b=>put(b,8));
  put(0, Math.min(4, nd*8-bits.length)); while(bits.length%8) bits.push(0);
  const cw = []; for(let i=0;i<bits.length;i+=8) cw.push(bits.slice(i,i+8).reduce((a,b)=>a<<1|b,0));
  for(let p=0xEC; cw.length<nd; p^=0xEC^0x11) cw.push(p);

  const exp = [], log = []; for(let i=0,x=1;i<255;i++){ exp[i]=exp[i+255]=x; log[x]=i; x<<=1; if(x&256) x^=0x11D; }
  const mul = (a,b)=>a&&b ? exp[log[a]+log[b]] : 0;
  let gen = [1];
  for(let i=0;i<ne;i++){ const g=new Array(gen.length+1).fill(0); gen.forEach((c,j)=>{ g[j]^=c; g[j+1]^=mul(c,exp[i]); }); gen=g; }
  const rem = cw.concat(new Array(ne).fill(0));
  for(let i=0;i<nd;i++){ const f=rem[i]; if(f) gen.forEach((g,j)=>rem[i+j]^=mul(g,f)); }
  const all = cw.concat(rem.slice(nd));

  const grid = [...Array(n)].map(()=>new Array(n).fill(false));
  const fn = [...Array(n)].map(()=>new Array(n).fill(false));
  const set = (x,y,d)=>{ grid[y][x]=d; fn[y][x]=true; };
  for(const [cx,cy] of [[3,3],[n-4,3],[3,n-4]])
    for(let dy=-4;dy<=4;dy++) for(let dx=-4;dx<=4;dx++){
      const x=cx+dx, y=cy+dy, d=Math.max(Math.abs(dx),Math.abs(dy));
      if(x>=0 && x<n && y>=0 && y<n) set(x,y, d!==2 && d!==4);
    }
  for(let i=8;i<n-8;i++){ set(6,i,i%2===0); set(i,6,i%2===0); }
  if(v>1) for(let dy=-2;dy<=2;dy++) for(let dx=-2;dx<=2;dx++) set(n-7+dx, n-7+dy, Math.max(Math.abs(dx),Math.abs(dy))!==1);
  const format = mask=>{
    const d = mask; /* level M is 00 */
    let r = d; for(let i=0;i<10;i++) r = (r<<1)^((r>>9)*0x537);
    const f = (d<<10|r)^0x5412, b = i=>(f>>i&1)===1;
    for(let i=0;i<6;i++) set(8,i,b(i));
    set(8,7,b(6)); set(8,8,b(7)); set(7,8,b(8));
    for(let i=9;i<15;i++) set(14-i,8,b(i));
    for(let i=0;i<8;i++) set(n-1-i,8,b(i));
    for(let i=8;i<15;i++) set(8,n-15+i,b(i));
    set(8,n-8,true);
  };
  format(0); /* reserve the format areas before placing data */

  let k = 0;
  for(let right=n-1; right>=1; right-=2){
    if(right===6) right=5;
    for(let vert=0;vert<n;vert++) for(let j=0;j<2;j++){
      const x = right-j, y = ((right+1)&2)===0 ? n-1-vert : vert;
      if(!fn[y][x]){ grid[y][x] = k<all.length*8 && (all[k>>3]>>(7-(k&7))&1)===1; k++; }
    }
  }

  const MASKS = [(x,y)=>(x+y)%2===0, (x,y)=>y%2===0, (x,y)=>x%3===0, (x,y)=>(x+y)%3===0,
    (x,y)=>(Math.floor(y/2)+Math.floor(x/3))%2===0, (x,y)=>x*y%2+x*y%3===0,
    (x,y)=>(x*y%2+x*y%3)%2===0, (x,y)=>((x+y)%2+x*y%3)%2===0];
  const apply = m=>{ for(let y=0;y<n;y++) for(let x=0;x<n;x++) if(!fn[y][x] && MASKS[m](x,y)) grid[y][x]=!grid[y][x]; };
  const penalty = ()=>{
    let p = 0, dark = 0;
    const line = get=>{
      let run = 1;
      for(let i=1;i<=n;i++){
        if(i<n && get(i)===get(i-1)) run++;
        else { if(run>=5) p += run-2; run = 1; }
      }
      for(let i=0;i+11<=n;i++){
        const s = [...Array(11)].map((_,j)=>get(i+j)?1:0).join('');
        if(s==='10111010000' || s==='00001011101') p += 40;
      }
    };
    for(let y=0;y<n;y++) line(x=>grid[y][x]);
    for(let x=0;x<n;x++) line(y=>grid[y][x]);
    for(let y=0;y<n;y++) for(let x=0;x<n;x++){
      if(grid[y][x]) dark++;
      if(x<n-1 && y<n-1){ const c=grid[y][x]; if(c===grid[y][x+1] && c===grid[y+1][x] && c===grid[y+1][x+1]) p += 3; }
    }
    return p + Math.floor(Math.abs(dark*20-n*n*10)/(n*n))*10;
  };
  let best = forceMask ?? 0, low = Infinity;
  if(forceMask==null) for(let m=0;m<8;m++){
    apply(m); format(m);
    const s = penalty(); if(s<low){ low=s; best=m; }
    apply(m);
  }
  apply(best); format(best);
  return grid;
}

/* The grid as an SVG, black on white with the 4-module quiet zone. */
function qrSvg(text){
  const g = qrGrid(text); if(!g) return '';
  const n = g.length; let d = '';
  for(let y=0;y<n;y++) for(let x=0;x<n;x++) if(g[y][x]) d += 'M'+(x+4)+' '+(y+4)+'h1v1h-1z';
  return '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 '+(n+8)+' '+(n+8)+'" shape-rendering="crispEdges"><rect width="100%" height="100%" fill="#fff"/><path d="'+d+'" fill="#000"/></svg>';
}

$('stateIn').innerHTML = Object.keys(PATCH_STATES).map(v=>'<option value="'+v+'">'+stateName(+v)+' ('+v+')</option>').join('');
$('faultIn').innerHTML = PATCH_FAULTS.map(f=>'<option value="'+f[0]+'">'+hex(f[0])+' — '+f[1]+'</option>').join('');
$('faultIn').value = 96;
['modelIn','snIn','resIn','stateIn','faultIn'].forEach(id=>$(id).oninput=()=>edited[id]=true);

function say(t){ $('msg').textContent=t; if(t) setTimeout(()=>{ if($('msg').textContent===t) $('msg').textContent=''; }, 4000); }

async function send(body, done){
  try {
    const r = await fetch('/patch',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});
    const t = await r.text();
    if(!r.ok) throw new Error(t.trim());
    show(JSON.parse(t)); say(done);
  } catch(e){ say('Failed — '+e.message); }
}

$('modelSet').onclick = ()=>{ edited.modelIn=false; send({command:'medtrumSetModel', units:+$('modelIn').value}, 'Model set'); };
$('snSet').onclick = ()=>{ edited.snIn=false; send({command:'medtrumSetSerial', sn:$('snIn').value.trim().toUpperCase()}, 'Serial set'); };
$('snNew').onclick = ()=>{ edited.snIn=false; send({command:'medtrumNewSerial'}, 'New serial: the app must forget this base'); };
$('resSet').onclick = ()=>{ edited.resIn=false; send({command:'medtrumSetReservoir', units:+$('resIn').value}, 'Reservoir set'); };
$('stateSet').onclick = ()=>{ edited.stateIn=false; send({command:'medtrumSetState', state:+$('stateIn').value}, 'State set'); };
$('faultSet').onclick = ()=>{ const c=+$('faultIn').value;
  if(sure('Fault the patch with '+hex(c)+' — '+faultName(c)+'? A faulted patch stops delivery and must be replaced.'))
    send({command:'medtrumSetFault', state:c}, 'Fault triggered'); };
$('faultClear').onclick = ()=>send({command:'medtrumSetFault', state:32}, 'Fault cleared');
$('crash').onclick = ()=>{ if(sure('Reboot the base at the next command? The phone loses its in-flight command.')) send({command:'medtrumCrash'}, 'Armed'); };
$('newPatch').onclick = ()=>{ if(sure('Forget this patch? The phone will need to activate a new one.')) send({command:'medtrumReset'}, 'New patch ready'); };

function chip(el, text, cls){ el.textContent=text; el.className='chip '+(cls||''); }

function show(p){
  last = p;
  $('title').textContent = 'Medtrum patch';
  $('base').textContent = p.serial;
  $('serial').textContent = p.serial;
  if($('qr').dataset.sn !== p.serial){ $('qr').dataset.sn = p.serial; $('qr').innerHTML = qrSvg(p.serial); }
  $('model').textContent = p.model + (p.model === 'MD8301' ? ' (300U)' : ' (200U)');
  if(!edited.modelIn) $('modelIn').value = p.model === 'MD8301' ? '300' : '200';
  $('reservoir').textContent = Math.round(p.reservoir*100)/100;
  chip($('state'), stateName(p.state), isFault(p.state) ? 'bad' : p.state===32 ? 'ok' : 'warn');
  $('stateName').textContent = stateName(p.state) + ' (' + p.state + ')';
  $('prime').textContent = PATCH_PRIME[p.state] || '—';
  $('clock').textContent = new Date((p.patchTime + 1388534400) * 1000).toISOString().replace('T',' ').slice(0,19) + ' UTC';
  $('battery').textContent = p.battery.toFixed(2) + ' V';
  $('fault').textContent = isFault(p.state) ? hex(p.state)+' — '+faultName(p.state) : 'none';
  if(!edited.resIn && document.activeElement!==$('resIn')) $('resIn').value = Math.round(p.reservoir*100)/100;
  if(!edited.snIn && document.activeElement!==$('snIn')) $('snIn').value = p.serial;
  if(!edited.stateIn) $('stateIn').value = String(p.state);
  chip($('link'), p.connected ? 'connected' : 'not connected', p.connected ? 'ok' : '');
}

async function refresh(){ if(document.getElementById('medtrumPanel').hidden) return; try { show(await (await fetch('/patch')).json()); } catch(e){} }
refresh(); setInterval(refresh, 1000);

/* ---- Patch history (GET /patch/log) ---- */
const EPOCH = 1388534400;          /* Medtrum seconds start at 2014-01-01 UTC */
const SANE_FLOOR = 189302400;      /* 2020-01-01: below it the clock was never set */
const REC_NAMES = {1:'Bolus',2:'Basal segment',3:'Alarm',5:'Time sync',8:'Type 8',9:'Daily total'};
const BASAL_KINDS = {1:'scheduled',6:'temp basal (absolute)',7:'temp basal (percent)'};
const END_REASONS = {0:'ran to its end or replaced',1:'low glucose suspend',2:'predicted low suspend',3:'auto suspend',
  4:'hourly maximum',5:'daily maximum',6:'suspended',8:'occlusion',9:'expired',10:'reservoir empty',11:'patch fault',
  12:'patch fault 2',13:'base fault',15:'battery empty',16:'stopped',17:'paused'};
const BOLUS_CAUSES = {0:'ran to its end',32:'stopped short'};
const esc = t=>String(t).replace(/[&<>"]/g, c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
function when(t){
  if(t < SANE_FLOOR) return 'unset clock ('+t+' s)';
  const d = new Date((t + EPOCH) * 1000);
  return d.toISOString().replace('T',' ').slice(0,19)+' UTC<br><span class="muted">'+esc(d.toLocaleString())+' local</span>';
}
const u = v=>v.toFixed(2);
function recordRow(r){
  let name = REC_NAMES[r.type] || ('Type '+r.type), at = '', det = '';
  if(r.type === 2){
    name += ' — '+(BASAL_KINDS[r.basalType] || ('basal type '+r.basalType));
    at = when(r.start)+'<br>to '+when(r.end);
    det = u(r.rate)+' U/h, '+u(r.delivered)+' U delivered; ended: '+(END_REASONS[r.reason] || 'reason')+' ('+r.reason+')';
  } else if(r.type === 1){
    at = when(r.start);
    det = (r.bolusType === 1 ? 'normal' : 'type '+r.bolusType)+', requested '+u(r.requested)+' U, delivered '+u(r.delivered)+' U; '+(BOLUS_CAUSES[r.cause] || 'cause')+' ('+r.cause+')';
  } else if(r.type === 3){
    at = when(r.at); det = 'code '+r.code+(r.code === 4 ? ' (suspended)' : '');
  } else if(r.type === 8){
    name += r.code === 1 ? ' (resumed)' : ''; at = when(r.at); det = 'code '+r.code;
  } else if(r.type === 5){
    at = when(r.after); det = 'clock before: '+(r.before < SANE_FLOOR ? 'unset ('+r.before+' s)' : when(r.before))+(r.before >= SANE_FLOOR ? ' (moved '+(r.after-r.before)+' s)' : '');
  }
  return '<tr><td>'+r.seq+'</td><td>'+esc(name)+'</td><td>'+at+'</td><td>'+det+'</td></tr>';
}
function readRow(rd, lg){
  const asked = '#'+rd.index+' of patch '+esc(rd.patchId);
  const ans = rd.code === 0 ? (REC_NAMES[rd.type] || ('type '+rd.type))+' (#'+rd.index+')'
    : 'no record (code '+rd.code+')'+(rd.unverified ? ' <span class="chip warn">unverified</span>' : '');
  return '<tr><td>'+when(rd.at)+'</td><td>'+asked+'</td><td>'+ans+'</td></tr>';
}
let histOldest = 0;
function showHistory(lg, append){
  $('histSummary').textContent = lg.newest
    ? 'Patch '+lg.patchId+': the log holds #'+lg.oldest+' to #'+lg.newest+'. The app has read '+lg.readsTotal+' record'+(lg.readsTotal === 1 ? '' : 's')+' since the board started or the patch was replaced.'
    : 'The log is empty: no patch, or nothing written yet. Records start at the first clock set of a patch.';
  const rows = lg.records.map(recordRow).join('');
  if(append) $('histRecords').insertAdjacentHTML('beforeend', rows); else $('histRecords').innerHTML = rows;
  if(lg.records.length) histOldest = lg.records[lg.records.length-1].seq;
  else if(!append) histOldest = 0;
  $('histOlder').hidden = !(histOldest > lg.oldest);
  $('histReads').innerHTML = lg.reads.map(rd=>readRow(rd, lg)).join('') || '<tr><td colspan="3" class="muted">No reads yet.</td></tr>';
}
let histMore = false; /* older pages shown: stop replacing the list on each poll */
async function refreshHistory(){
  if(document.getElementById('medtrumPanel').hidden || !$('hist').open || histMore) return;
  try { showHistory(await (await fetch('/patch/log?max=100')).json(), false); } catch(e){}
}
$('hist').addEventListener('toggle', ()=>{ histMore = false; refreshHistory(); });
$('histOlder').onclick = async ()=>{
  try { histMore = true; showHistory(await (await fetch('/patch/log?max=100&before='+histOldest)).json(), true); }
  catch(e){ say('Failed — '+e.message); }
};
setInterval(refreshHistory, 3000);


})();
