(function(){
const $ = id=>document.getElementById('t'+id);
const ADVERTISING = ['not discoverable','discoverable, no code showing','showing its pairing code','pairing, second step'];
const CATEGORY = ['','reminder','alert','alarm','CGM alert','malfunction'];
const NAMED = {'2,0':'low insulin alert','2,2':'low power alert','3,2':'occlusion alarm','3,18':'resume pump alarm','3,23':'resume pump alarm'};
const WORKFLOW = ['none under way','changing the cartridge','filling the tubing'];
let edited = {}, last = {};
['codeIn','stateIn','resIn','batIn'].forEach(id=>$(id).oninput=()=>edited[id]=true);
const u = (v, d)=>(+v).toFixed(d == null ? 2 : d);

function say(t){ $('msg').textContent=t; if(t) setTimeout(()=>{ if($('msg').textContent===t) $('msg').textContent=''; }, 5000); }

/* Ask on the page itself, not with confirm(): the first tap arms the button
 * and says what it will do; a second within 5 s goes ahead. */
function sure(b, q){
  if(b.dataset.armed){ clearTimeout(+b.dataset.armed); delete b.dataset.armed; b.textContent = b.dataset.label; return true; }
  b.dataset.label = b.textContent; b.textContent = 'Tap again to confirm';
  b.dataset.armed = setTimeout(()=>{ delete b.dataset.armed; b.textContent = b.dataset.label; }, 5000);
  say(q); return false;
}

async function send(body, done){
  try {
    const r = await fetch('/tandem',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});
    const t = await r.text();
    if(!r.ok) throw new Error(t.trim());
    show(JSON.parse(t)); say(done);
  } catch(e){ say('Failed — '+e.message); }
}

function chip(el, text, cls){ el.textContent=text; el.className='chip '+(cls||''); }
function span(s){ const h=Math.floor(s/3600), m=Math.floor(s%3600/60); return (h ? h+' h ' : '')+m+' min '+(s%60)+' s'; }

function show(p){
  last = p;
  $('reservoir').textContent = u(p.reservoir, 1);
  chip($('state'), p.suspended ? 'suspended' : 'delivering', p.suspended ? 'warn' : 'ok');
  $('basal').textContent = u(p.rate, 3)+' U/h now, '+u(p.profileRate, 3)+' U/h in the profile';
  $('temp').textContent = p.tempActive ? p.tempPercent+' %, '+Math.ceil(p.tempLeft/60)+' min left' : 'none';
  $('bolus').textContent = p.bolusActive ? u(p.bolusDelivered)+' of '+u(p.bolusTotal)+' U' : 'none';
  $('iob').textContent = u(p.iob)+' U';
  $('ciq').textContent = p.controlIq ? 'on' : 'off';
  $('battery').textContent = p.battery+' %';
  $('alerts').textContent = p.alerts.length ? p.alerts.map(a=>NAMED[a.category+','+a.bit] || (CATEGORY[a.category]+' '+a.bit)).join(', ') : 'nothing';
  $('history').textContent = p.historyRecords+' records written, the newest '+p.historyKept+' kept';
  $('workflow').textContent = (WORKFLOW[p.workflow] || p.workflow) + (p.workflow === 1 ? (p.cartridgeLoaded ? ': the new cartridge is in' : p.cartridgeReady ? ': ready for the cartridge' : ': not ready yet') : '');
  $('fill').textContent = p.fillButtonDown ? 'Let go of the fill button' : 'Hold the fill button';
  if(!edited.resIn && document.activeElement!==$('resIn')) $('resIn').value = u(p.reservoir, 1);
  if(!edited.batIn && document.activeElement!==$('batIn')) $('batIn').value = p.battery;
  if(document.activeElement!==$('cycle')) $('cycle').checked = !!p.basalCycle;
  $('name').textContent = p.name;
  $('nameFull').textContent = p.name;
  $('serial').textContent = p.serial;
  $('code').textContent = p.pairingCode;
  chip($('paired'), p.paired ? 'a phone has paired' : 'not paired', p.paired ? 'ok' : 'warn');
  chip($('link'), p.connected ? 'connected' : 'not connected', p.connected ? 'ok' : '');
  $('phone').textContent = !p.connected ? 'not connected' : p.session ? 'connected, paired on this connection' : 'connected, not yet paired on this connection';
  $('adv').textContent = ADVERTISING[p.pairingState] || p.pairingState;
  $('api').textContent = p.apiVersion;
  $('since').textContent = span(p.timeSinceReset);
  if(!edited.codeIn && document.activeElement!==$('codeIn')) $('codeIn').value = p.pairingCode;
  if(!edited.stateIn && document.activeElement!==$('stateIn')) $('stateIn').value = String(p.pairingState);
}

$('codeSet').onclick = ()=>{
  const code = $('codeIn').value.trim();
  if(!/^[0-9]{6}$/.test(code)){ say('The pairing code is six digits.'); return; }
  edited.codeIn = false; send({command:'tandemPairingCode', code}, 'Pairing code set');
};
$('stateSet').onclick = ()=>{ edited.stateIn = false; send({command:'tandemPairingState', state:+$('stateIn').value}, 'Pairing mode set'); };
$('resSet').onclick = ()=>{ edited.resIn = false; send({command:'tandemReservoir', units:+$('resIn').value}, 'Cartridge set'); };
$('batSet').onclick = ()=>{ edited.batIn = false; send({command:'tandemBattery', percent:+$('batIn').value}, 'Battery set'); };
$('raise').onclick = ()=>{ const [category, bit] = $('raiseIn').value.split(',').map(Number); send({command:'tandemRaise', category, bit, fault: category === 5 ? 1 : 0}, 'Raised'); };
$('cartSet').onclick = ()=>send({command:'tandemCartridgeInsert', units:+$('cartIn').value}, 'The cartridge is in');
$('fill').onclick = ()=>send({command:'tandemFillButton', down:!last.fillButtonDown}, last.fillButtonDown ? 'Button let go' : 'Button held');
$('cycle').onchange = ()=>send({command:'tandemBasalCycle', on:$('cycle').checked}, $('cycle').checked ? 'Basal records on' : 'Basal records off');
$('forget').onclick = e=>{ if(sure(e.currentTarget, 'Forget the pairing? The phone is dropped and has to pair again with the code.')) send({command:'tandemForget'}, 'Pairing forgotten'); };
$('new').onclick = e=>{ if(sure(e.currentTarget, 'Forget this pump? The phone will need to pair with a new one.')) send({command:'tandemNew'}, 'A new pump'); };

async function refresh(){ if(document.getElementById('tandemPanel').hidden) return; try { show(await (await fetch('/tandem')).json()); } catch(e){} }
refresh(); setInterval(refresh, 1000);
})();
