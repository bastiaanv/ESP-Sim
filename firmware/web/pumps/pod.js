(function(){

const ALERTS = ["Auto-off","Unused","Shutdown imminent","Expiration reminder","Low reservoir","Suspended reminder","Suspend expired","Lifecycle"];
const FAULTS = [
  [1,"Flash erase failed"],
  [2,"Flash store failed"],
  [3,"Basal subcommand table corruption"],
  [5,"Basal step corruption"],
  [6,"RTC interrupt or pump encoder table corruption"],
  [7,"Wire overdriven timeout"],
  [8,"Invalid beep value"],
  [9,"Invalid beep repeat pattern value"],
  [10,"Temp basal step corruption"],
  [11,"Temp basal subcommand table corruption"],
  [13,"Reset due to COP"],
  [14,"Reset due to illegal opcode"],
  [15,"Reset due to illegal address"],
  [16,"Reset due to SAWCOP Safety check"],
  [17,"Bolus step corruption"],
  [18,"Reset due to Low Voltage Detect"],
  [19,"Message length too long"],
  [20,"Occluded Reported as \"Occlusion detected\""],
  [21,"Bolus program corruption"],
  [22,"Bolus log corruption Safety check"],
  [23,"Corruption in a validated table"],
  [24,"Reservoir empty or exceeded maximum pulse delivery Reported as \"Empty reservoir\""],
  [25,"Load error before starting pulse"],
  [26,"Power Switch Array problem before starting pulse"],
  [27,"Tick count unexpectedly not zero when starting pulse"],
  [28,"Exceeded maximum Pod life of 80 hours Reported as \"Pod expired\""],
  [29,"Commissioned bit unexpectedly not set"],
  [30,"Unexpected commissioned state upon reset"],
  [31,"Alerts table corruption"],
  [32,"Validate encoder count error when bolusing"],
  [33,"Bad timer variable state"],
  [34,"Unexpected RTC Modulo Register value during reset"],
  [35,"Calibrate timer problem"],
  [37,"Tick interrupt handler unexpectedly called"],
  [39,"Failed to set up alerts for tank fill operation"],
  [40,"Bad arg or state"],
  [41,"Alert #0 auto-off timeout Auto-off"],
  [42,"Alert #1 auto-off timeout Not used"],
  [43,"Alert #2 auto-off timeout Not used"],
  [44,"Alert #3 auto-off timeout Not used"],
  [45,"Alert #4 auto-off timeout Not used"],
  [46,"Alert #5 auto-off timeout Not used"],
  [47,"Alert #6 auto-off timeout Not used"],
  [48,"Alert #7 auto-off timeout Not used"],
  [49,"Incorrect pod state for command"],
  [50,"Bad COP value during startup testing"],
  [51,"Multi Command Timeout Fault"],
  [52,"Reset from unknown cause More likely on third day of use due to low batteries and/or static electricity"],
  [53,"SAW Veto Status unexpectedly not set"],
  [54,"External pin reset with incorrect pod progress"],
  [55,"Bad beep pattern state variable"],
  [56,"Unexpected wire state"],
  [57,"Bad variable value for LOAD1/LOAD2 test"],
  [58,"Invalid value in message processing"],
  [59,"SAW reset testing failure"],
  [60,"MCP COP testing failure"],
  [61,"Problem with step sensor pump anchor"],
  [62,"Flash initialization or write error"],
  [64,"Encoder open count too high Probable pump issue"],
  [65,"Encoder count excessive variance"],
  [66,"Encoder count too low Safety check"],
  [67,"Encoder count problem"],
  [68,"Open load wire 1 detected Software or hardware failure in Pod"],
  [69,"Open load wire 2 detected Software or hardware failure in Pod"],
  [70,"Problem with Power Switch Array Status and Control Register values"],
  [71,"Problem with SAW VETO"],
  [72,"Bad timer calibration"],
  [73,"Bad timer high value"],
  [74,"Bad timer period value"],
  [75,"Bad ICS trim value"],
  [76,"Unable to trim ICS correctly"],
  [77,"Bad timer calibration mode"],
  [78,"SAW trim error Safety check"],
  [79,"Unexpected RF transmission error set during reset"],
  [80,"Timer Pulse-width Modulator 2 overflow Static electricity"],
  [81,"Bad state before starting pump"],
  [82,"Out of Lock Status Latch"],
  [83,"Wrong Rx sensitively value"],
  [84,"Packet frame length too long"],
  [85,"Unexpected IRQ high"],
  [86,"Unexpected IRQ low"],
  [87,"Pump check table corrupt"],
  [88,"Bad pump check table parameters"],
  [89,"Error updating pump check table"],
  [90,"Pump check table values too high"],
  [91,"Pump check table corruption"],
  [92,"Prime open count too low Problem with a safety check after priming"],
  [93,"Bad RF Carrier Detect Threshold"],
  [94,"Write flash byte to disable flash security failed"],
  [95,"Both wire 1 and wire 2 open before starting pump"],
  [96,"Timed pump check startup problem 1 Possible pump issue/occlusion"],
  [97,"Timed pump check startup problem 2 Possible pump issue/occlusion"],
  [98,"Timed pump check excess timeouts 1 Possible pump issue/occlusion"],
  [102,"Timed pump check excess timeouts 2 Possible pump issue/occlusion"],
  [103,"Timed pump check excess timeouts 3 Possible pump issue/occlusion"],
  [104,"Timed pump check pulse issue Possible pump issue/occlusion"],
  [105,"Timed pump check bolus problem Possible pump issue/occlusion"],
  [106,"Timed pump check above threshold Possible pump issue/occlusion"],
  [128,"Basal under infusion"],
  [129,"Basal over infusion"],
  [130,"Temp basal under infusion"],
  [131,"Temp basal over infusion"],
  [132,"Bolus under infusion"],
  [133,"Bolus over infusion"],
  [134,"Basal over infusion pulse"],
  [135,"Temp basal over infusion pulse"],
  [136,"Bolus over infusion pulse"],
  [137,"Immediate bolus under infusion pulse"],
  [138,"Extended bolus over infusion pulse"],
  [139,"Insulin schedule table corruption"],
  [141,"Bad pulse type parameter"],
  [142,"Sync request with no active temp basal"],
  [143,"Insulin command parse unexpectedly failed"],
  [144,"Bad Insulin Schedule Table selection parameter"],
  [145,"Basal pulse request with no active basal insulin schedule"],
  [146,"Temp basal pulse request with no active temp basal insulin schedule"],
  [147,"Bolus pulse request with with no active bolus insulin schedule"],
  [149,"Bad insulin command table specification"],
  [150,"Bolus termination with incorrect values"],
  [151,"Bad open transitions pod progress or count"]
];
const $ = id=>document.getElementById('p'+id);
const hex = n=>'0x'+n.toString(16).toUpperCase().padStart(2,'0');
const units = u=>(Math.round(u*100)/100)+' U';
const time = iso=>new Date(iso).toLocaleTimeString([], {timeStyle:'short'});
const faultName = c=>{ const f=FAULTS.find(f=>f[0]===c); return f ? f[1] : 'unknown'; };
let last = {}, edited = {};

ALERTS.forEach((n,i)=>{ const l=document.createElement('label');
  l.innerHTML='<input type="checkbox" data-slot="'+i+'"> '+n+' ('+i+')'; $('alertChecks').appendChild(l); });
$('faultIn').innerHTML = FAULTS.map(f=>'<option value="'+f[0]+'">'+hex(f[0])+' — '+f[1].replace(/&/g,'&amp;').replace(/</g,'&lt;')+'</option>').join('');
$('faultIn').value = 28;
['resIn','ageIn'].forEach(id=>$(id).oninput=()=>edited[id]=true);
$('alertChecks').onchange = ()=>edited.alerts=true;

/* Ask on the page itself, not with confirm(): the captive-portal sheet a phone
 * opens on joining the board's Wi-Fi shows no pop-ups (iOS answers them Cancel),
 * so a button behind one did nothing there. The first tap arms the button and
 * says what it will do; a second tap within 5 s goes ahead. */
function sure(q, tell){
  const b = window.event && window.event.currentTarget;
  if(!b || !b.tagName) return confirm(q);
  if(b.dataset.armed){ clearTimeout(+b.dataset.armed); delete b.dataset.armed; b.textContent = b.dataset.label; return true; }
  b.dataset.label = b.textContent; b.textContent = 'Tap again to confirm';
  b.dataset.armed = setTimeout(()=>{ delete b.dataset.armed; b.textContent = b.dataset.label; }, 5000);
  (tell || say)(q); return false;
}
function say(t){ $('msg').textContent=t; if(t) setTimeout(()=>{ if($('msg').textContent===t) $('msg').textContent=''; }, 4000); }

async function send(body, done){
  try {
    const r = await fetch('/command',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});
    const t = await r.text();
    if(!r.ok) throw new Error(t.trim());
    show(JSON.parse(t)); say(done);
  } catch(e){ say('Failed — '+e.message); }
}

$('resSet').onclick = ()=>{ edited.resIn=false; send({command:'changeReservoir', value:+$('resIn').value}, 'Reservoir set'); };
$('ageSet').onclick = ()=>{ edited.ageIn=false; send({command:'setActiveTime', value:Math.round(+$('ageIn').value*60)}, 'Pod age set'); };
document.querySelectorAll('[data-hours]').forEach(b=>b.onclick=()=>{ edited.ageIn=false;
  send({command:'setActiveTime', value:Math.round(+b.dataset.hours*60)}, 'Pod age set to '+b.dataset.hours+' h'); });
$('alertsSet').onclick = ()=>{ let m=0; document.querySelectorAll('#palertChecks input').forEach(c=>{ if(c.checked) m|=1<<+c.dataset.slot; });
  edited.alerts=false; send({command:'setAlerts', value:m}, 'Alerts set'); };
$('faultSet').onclick = ()=>{ const c=+$('faultIn').value;
  if(sure('Fault the pod with '+hex(c)+' — '+faultName(c)+'? A faulted pod stops delivery and must be replaced.'))
    send({command:'setFault', value:c}, 'Fault triggered'); };
$('faultClear').onclick = ()=>send({command:'setFault', value:0}, 'Fault cleared');
$('crashBefore').onclick = ()=>send({command:'crashNextCommand', beforeProcessing:true}, 'Armed');
$('crashAfter').onclick = ()=>send({command:'crashNextCommand', beforeProcessing:false}, 'Armed');

$('typeSet').onclick = ()=>{ const o5 = last.podType === 'Omnipod 5', name = o5 ? 'DASH' : 'Omnipod 5';
  if(sure((last.paired ? 'This '+last.podType+' pod is paired with a phone, and switching ends it. Discard it in the app first.\n\n' : '')
      +'Forget this pod and become a new, unpaired '+name+' pod?'))
    send({command:'setPodType', value:o5 ? 0 : 1}, 'Now a new '+name+' pod'); };
$('newPod').onclick = ()=>{ if(sure('Forget this pod? The phone will need to pair a new one.')) send({command:'resetPod'}, 'New pod ready'); };

function chip(el, text, cls){ el.textContent=text; el.className='chip '+(cls||''); }

function show(s){
  last = s;
  $('title').textContent = (s.podType || 'DASH') + ' pod';
  $('typeNow').textContent = 'This is an '+(s.podType === 'Omnipod 5' ? 'Omnipod 5' : 'Omnipod DASH')+' pod, '+(s.paired ? 'paired with a phone.' : 'not paired yet.');
  $('typeSet').textContent = 'Switch to '+(s.podType === 'Omnipod 5' ? 'DASH' : 'Omnipod 5');
  $('typeSet').disabled = false;
  $('podid').textContent = s.id ? 'id '+s.id : (s.paired ? '' : 'not paired');
  chip($('link'), s.connected ? 'connected' : 'not connected', s.connected ? 'ok' : '');
  $('reservoir').textContent = Math.round(s.reservoir*100)/100;
  const p = s.fault ? ['bad'] : s.progress>=8 && s.progress<=9 ? ['ok'] : ['warn'];
  chip($('progress'), s.progressName, p[0]);
  $('delivered').textContent = units(s.delivered);
  const h = Math.floor(s.minutesActive/60), m = s.minutesActive%60;
  $('age').textContent = s.paired ? h+' h '+m+' min of 80 h' : '—';
  $('basal').textContent = s.basalActive ? 'running' : 'not running';
  $('temp').textContent = s.tempBasalActive ? 'until '+time(s.tempBasalEnd) : 'none';
  $('bolus').textContent = s.bolusActive ? units(s.bolusRemaining)+' left' : 'none';
  const active = ALERTS.filter((n,i)=>s.alerts & (1<<i));
  $('alertsNow').textContent = active.length ? active.join(', ') : 'none';
  $('faultNow').textContent = s.fault ? hex(s.fault)+' — '+faultName(s.fault)+' (at '+s.faultMinutes+' min)' : 'none';
  if(!edited.resIn && document.activeElement!==$('resIn')) $('resIn').value = Math.round(s.reservoir*100)/100;
  if(!edited.ageIn && document.activeElement!==$('ageIn')) $('ageIn').value = Math.round(s.minutesActive/15)/4;
  if(!edited.alerts) document.querySelectorAll('#palertChecks input').forEach(c=>c.checked = !!(s.alerts & (1<<+c.dataset.slot)));
  $('crashNote').firstChild.textContent = s.crashNext
    ? 'Armed: the ESP32 reboots '+s.crashNext+' processing the next command that changes delivery. '
    : 'The ESP32 reboots at the next command that changes delivery, leaving the phone without a response, then comes back as the same pod. Watch how the app recovers.';
  $('msgSeq').textContent = s.msgSeq; $('cmdSeq').textContent = s.cmdSeq; $('nonceSeq').textContent = s.nonceSeq;
  $('eapSeq').textContent = s.eapAkaSeq; $('progSeq').textContent = s.lastProgSeqNum;
}

async function refresh(){ if(document.getElementById('podPanel').hidden) return; try { show(await (await fetch('/status')).json()); } catch(e){} }
refresh(); setInterval(refresh, 1000);


})();
