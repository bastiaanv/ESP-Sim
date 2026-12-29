(function(){
const $ = id=>document.getElementById('d'+id);
const ALARMS = {
  1:'Battery empty',
  2:'Pump error',
  3:'Occlusion',
  4:'Low battery',
  5:'Shutdown',
  6:'Basal compare',
  8:'Low reservoir',
  9:'Empty reservoir',
  10:'Check shaft',
  11:'Basal max',
  12:'Daily max'
};
const PROFILES = ['A','B','C','D'];
let edited = {}, last = {};
['resIn','batIn','maxBolusIn','maxDailyIn','maxBasalIn'].forEach(id=>$(id).oninput=()=>edited[id]=true);
const u = (v, d)=>(+v).toFixed(d == null ? 2 : d);
const alarmName = c=>ALARMS[c] ? ALARMS[c]+' ('+c+')' : 'code '+c;
const pad2 = n=>String(n).padStart(2,'0');
function formatLocalTime(ms){
  const d = new Date(ms);
  return pad2(d.getHours())+':'+pad2(d.getMinutes())+':'+pad2(d.getSeconds());
}
function formatLocal(ms){
  const d = new Date(ms);
  return d.getFullYear()+'-'+pad2(d.getMonth()+1)+'-'+pad2(d.getDate())+' '+formatLocalTime(ms);
}
function formatOffset(sec){
  if(!sec) return '0 s';
  const sign = sec > 0 ? '+' : '−';
  const abs = Math.abs(sec);
  const m = Math.floor(abs / 60), s = abs % 60;
  if(m === 0) return sign+s+' s';
  return s === 0 ? sign+m+' min' : sign+m+' min '+s+' s';
}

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
    const r = await fetch('/dana',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});
    const t = await r.text();
    if(!r.ok) throw new Error(t.trim());
    show(JSON.parse(t)); say(done);
  } catch(e){ say('Failed — '+e.message); }
}

function chip(el, text, cls){ el.textContent=text; el.className='chip '+(cls||''); }

function show(p){
  last = p;
  $('name').textContent = p.name || '';
  $('nameFull').textContent = p.name || '—';
  $('code').textContent = p.pairingCode || '—';
  chip($('link'), p.connected ? 'connected' : 'not connected', p.connected ? 'ok' : '');
  $('reservoir').textContent = u(p.reservoir, 2);
  if(p.alarm != null) chip($('state'), 'alarm', 'bad');
  else if(p.suspended) chip($('state'), 'suspended', 'warn');
  else if(!p.primed) chip($('state'), 'not primed', 'warn');
  else chip($('state'), 'delivering', 'ok');
  const prof = p.profile != null ? ', profile '+(PROFILES[p.profile] || p.profile) : '';
  $('basal').textContent = u(p.basal, 2)+' U/h'+prof;
  $('temp').textContent = p.tempPercent != null ? p.tempPercent+' %, '+(p.tempMinutesLeft != null ? p.tempMinutesLeft : 0)+' min left' : 'none';
  $('ext').textContent = p.extended != null ? u(p.extendedGiven || 0, 2)+' of '+u(p.extended, 2)+' U' : 'none';
  $('bolus').textContent = p.bolus != null ? u(p.bolusGiven || 0, 2)+' of '+u(p.bolus, 2)+' U' : 'none';
  $('daily').textContent = u(p.dailyTotal, 2)+' / '+u(p.maxDaily, 2)+' U'+(p.dailyMaxReached ? ' (max reached)' : '');
  $('battery').textContent = p.battery+' %';
  $('alarm').textContent = p.alarm != null ? alarmName(p.alarm) : 'none';
  const pcMs = Date.now();
  $('pcClock').textContent = formatLocal(pcMs);
  if(p.pumpTime != null){
    const pumpMs = p.pumpTime * 1000;
    const pcSec = Math.floor(pcMs / 1000);
    const diffSec = Math.round(p.pumpTime - pcSec);
    const offSec = p.clockOffsetSec || 0;
    $('clockTime').textContent = formatLocalTime(pumpMs);
    $('clockFull').textContent = formatLocal(pumpMs);
    $('clock').textContent = formatLocal(pumpMs) + (Math.abs(diffSec) > 2 ? ' ('+formatOffset(diffSec)+')' : '');
    if(Math.abs(diffSec) <= 2 && !offSec){
      chip($('clockChip'), 'in sync', 'ok');
      $('clockDiff').textContent = 'in sync ('+formatOffset(diffSec)+')';
    } else {
      chip($('clockChip'), formatOffset(diffSec), 'warn');
      const dir = diffSec > 0 ? 'ahead of computer' : diffSec < 0 ? 'behind computer' : 'matches computer';
      const extra = Math.abs(diffSec - offSec) > 5 ? '; sim offset '+formatOffset(offSec) : '';
      $('clockDiff').textContent = formatOffset(diffSec)+' ('+dir+extra+')';
    }
  } else {
    $('clock').textContent = '—';
    $('clockTime').textContent = '—';
    $('clockFull').textContent = '—';
    $('clockDiff').textContent = '—';
    chip($('clockChip'), '—', '');
  }
  $('suspend').textContent = p.suspended ? 'Resume' : 'Suspend';
  if(!edited.resIn && document.activeElement!==$('resIn')) $('resIn').value = u(p.reservoir, 2);
  if(!edited.batIn && document.activeElement!==$('batIn')) $('batIn').value = p.battery;
  if(!edited.maxBolusIn && document.activeElement!==$('maxBolusIn')) $('maxBolusIn').value = u(p.maxBolus, 2);
  if(!edited.maxDailyIn && document.activeElement!==$('maxDailyIn')) $('maxDailyIn').value = u(p.maxDaily, 2);
  if(!edited.maxBasalIn && document.activeElement!==$('maxBasalIn')) $('maxBasalIn').value = u(p.maxBasal, 2);
}

$('refillBtn').onclick = ()=>send({command:'danaRefill', units:+$('refillIn').value}, 'Reservoir refilled; prime tube to resume delivery');
$('primeTubeBtn').onclick = ()=>send({command:'danaPrime', units:+$('primeTubeIn').value, cannula:false}, 'Tube primed');
$('primeCanBtn').onclick = ()=>send({command:'danaPrime', units:+$('primeCanIn').value, cannula:true}, 'Cannula primed');
$('resSet').onclick = ()=>{ edited.resIn = false; send({command:'danaSetReservoir', units:+$('resIn').value}, 'Reservoir set'); };
$('batSet').onclick = ()=>{ edited.batIn = false; send({command:'danaSetBattery', percent:+$('batIn').value}, 'Battery set'); };
$('suspend').onclick = ()=>{ const on = !last.suspended; send({command:'danaSuspend', on}, on ? 'Suspended' : 'Resumed'); };
$('alarmRaise').onclick = ()=>{ const code = +$('alarmIn').value; send({command:'danaAlarm', code}, 'Alarm raised: '+alarmName(code)); };
$('alarmClear').onclick = ()=>send({command:'danaClearAlarm'}, 'Alarm cleared');
function desyncMinutes(){
  const m = Math.round(+$('desyncMin').value);
  if(!Number.isFinite(m) || m < 1 || m > 20){ say('Desync amount must be 1 to 20 minutes.'); return null; }
  $('desyncMin').value = String(m);
  return m;
}
$('desyncBehind').onclick = ()=>{ const m = desyncMinutes(); if(m != null) send({command:'danaSetClockOffset', minutes:-m}, 'Pump clock set '+m+' min behind'); };
$('desyncAhead').onclick = ()=>{ const m = desyncMinutes(); if(m != null) send({command:'danaSetClockOffset', minutes:m}, 'Pump clock set '+m+' min ahead'); };
$('desyncSync').onclick = ()=>send({command:'danaSetClockOffset', minutes:0}, 'Pump clock synced to board time');
$('limitsSet').onclick = ()=>{
  edited.maxBolusIn = edited.maxDailyIn = edited.maxBasalIn = false;
  send({
    command:'danaSetLimits',
    maxBolus:+$('maxBolusIn').value,
    maxDaily:+$('maxDailyIn').value,
    maxBasal:+$('maxBasalIn').value
  }, 'Limits set');
};
$('bonds').onclick = e=>{ if(sure(e.currentTarget, 'Forget every Bluetooth bond? The phone must pair again with the code.')) send({command:'danaForgetBonds'}, 'Bluetooth bonds forgotten'); };
$('reset').onclick = e=>{ if(sure(e.currentTarget, 'Reset this pump? Name and pairing code stay the same, history and delivery are cleared.')) send({command:'danaReset'}, 'Pump reset'); };
$('new').onclick = e=>{ if(sure(e.currentTarget, 'Make a new Dana-i? Generates a new name and pairing code and restarts the board.')) send({command:'danaNewPump'}, 'Restarting as a new Dana-i…'); };

async function refresh(){ if(document.getElementById('danaPanel').hidden) return; try { show(await (await fetch('/dana')).json()); } catch(e){} }
refresh(); setInterval(refresh, 1000);
})();
