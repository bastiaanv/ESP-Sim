(function(){
  const $ = id => document.getElementById(id);
  const u2 = h => (h/100).toFixed(2);
  let last = {};
  function say(t){ $('ypMsg').textContent = t; if(t) setTimeout(()=>{ if($('ypMsg').textContent===t) $('ypMsg').textContent=''; }, 4000); }
  async function send(body, done){
    try {
      const r = await fetch('/ypso',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});
      const t = await r.text(); if(!r.ok) throw new Error(t.trim());
      const j = JSON.parse(t); say(done); return j;
    } catch(e){ say('Failed — '+e.message); return null; }
  }
  $('ypSet').onclick = async ()=>{
    const r = $('ypResIn').value.trim();
    await send({command:'ypsoReservoir', hundredths: r==='' ? -1 : Math.round(+r*100)}, 'Reservoir set');
    const j = await send({command:'ypsoBattery', level:+$('ypBatIn').value}, 'Battery set'); if(j) show(j);
  };
  async function priming(command, input, done){
    const u = +$(input).value;
    if(!(u > 0)){ say('Enter an amount in units'); return; }
    const j = await send({command, hundredths: Math.round(u*100)}, done+' '+u.toFixed(2)+' U'); if(j) show(j);
  }
  $('ypCart').onclick = ()=>priming('ypsoCartridge', 'ypCartIn', 'New cartridge:');
  $('ypLine').onclick = ()=>priming('ypsoPrimeLine', 'ypLineIn', 'Line primed:');
  $('ypCan').onclick = ()=>priming('ypsoFillCannula', 'ypCanIn', 'Cannula filled:');
  $('ypSuspend').onclick = async ()=>{
    const on = !(last && last.suspended);
    const j = await send({command:'ypsoSuspend', on:on}, on ? 'Suspended' : 'Resumed'); if(j) show(j);
  };
  $('ypReboot').onclick = async ()=>{
    if(sure('Restart the pump? Its reboot counter goes up, and the phone must authorise again.', say)){
      const j = await send({command:'ypsoReboot'}, 'Pump restarted'); if(j) show(j);
    }
  };
  $('ypOpen').onchange = async ()=>{
    const on = $('ypOpen').checked;
    const j = await send({command:'ypsoOpen', on:on}, on ? 'Any phone gets in' : 'Only the pump password gets in'); if(j) show(j);
  };
  $('ypBonds').onclick = ()=>{
    if(sure('Forget every Bluetooth bond? The phone must pair again (and may need to forget the pump too).', say)) send({command:'ypsoForgetBonds'}, 'Bonds forgotten');
  };
  function chip(el, text, cls){ el.textContent=text; el.className='chip '+(cls||''); }
  function show(y){
    if(!y.active) return;
    last = y;
    $('ypTitle').textContent = 'YpsoPump';
    $('ypName').textContent = y.name+' (serial '+String(y.serial).padStart(8,'0')+')';
    chip($('ypLink'), y.connected ? 'connected' : 'not connected', y.connected ? 'ok' : '');
    $('ypPassBox').hidden = !y.passkey; $('ypPasskey').textContent = y.passkey || '—';
    if(document.activeElement!==$('ypOpen')) $('ypOpen').checked = !!y.open;
    $('ypRes').textContent = y.reservoir < 0 ? 'no cartridge' : u2(y.reservoir);
    const empty = y.suspended && y.reservoir === 0 && y.lastAlarm === 104;
    chip($('ypState'), empty ? 'cartridge empty' : y.suspended ? 'suspended' : 'running', y.suspended ? 'warn' : 'ok');
    $('ypFw').textContent = y.firmware;
    $('ypPhone').textContent = !y.connected ? 'not connected' : y.authorized ? 'connected, authorised' : y.open ? 'connected (let in without a password)' : 'connected, not authorised';
    $('ypBasal').textContent = u2(y.basalNow)+' U/h';
    $('ypTbr').textContent = y.tbrPercent===100 ? 'none' : y.tbrPercent+' %, '+y.tbrLeft+' min left';
    $('ypBolus').textContent = y.bolusActive ? u2(y.bolusDelivered)+' of '+u2(y.bolusTotal)+' U' : 'none';
    $('ypExt').textContent = y.extendedActive ? u2(y.extendedDelivered)+' of '+u2(y.extendedTotal)+' U' : 'none';
    $('ypCounters').textContent = 'reboot '+y.reboot+', read '+y.readCounter+', write '+y.writeCounter+', '+y.events+' history entries, '+y.alarms+' alarms';
    $('ypSuspend').textContent = y.suspended ? 'Resume' : 'Suspend';
    if(document.activeElement!==$('ypResIn')) $('ypResIn').value = y.reservoir < 0 ? '' : u2(y.reservoir);
    if(document.activeElement!==$('ypBatIn')) $('ypBatIn').value = String(y.battery);
  }
  async function refreshYpso(){ if($('ypsoPanel').hidden) return; try { show(await (await fetch('/ypso')).json()); } catch(e){} }
  refreshYpso(); setInterval(refreshYpso, 1500);
})();
