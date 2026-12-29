$('g6New').onclick = ()=>{ const id=$('g6Id').value.trim().toUpperCase();
  if(!sure('Start '+(id?'G6 transmitter '+id:'a new G6 transmitter')+'?')) return;
  cgmSend({command:'cgmNew', kind:6, id:id}, 'Started a G6'); };
$('g7New').onclick = ()=>{ if(!sure('Start a new G7 sensor? It makes a new pairing code.')) return;
  cgmSend({command:'cgmNew', kind:7, id:''}, 'Started a G7'); };
$('cgmAnubis').onchange = ()=>cgmSend({command:'cgmAnubis', on:$('cgmAnubis').checked}, $('cgmAnubis').checked ? 'Anubis transmitter' : 'Stock transmitter');
$('cgmBatterySet').onclick = ()=>{ cgmEdited.cgmBattery=false; cgmSend({command:'cgmBattery', level:+$('cgmBattery').value}, 'Battery set'); };
$('cgmAdv').onclick = ()=>{ const stop=cgmStatus&&cgmStatus.advertising; cgmSend({command:stop?'cgmStopAdvertise':'cgmForceAdvertise'}, stop ? 'Stopped advertising' : 'Advertising for a minute'); };
$('cgmSend').onclick = ()=>cgmSend({command:'cgmForceReading'}, 'Sent a random reading');
function showDexcom(c){
  const kind = c.kind|0;
  if(kind===6 && document.activeElement!==$('g6Id') && !$('g6Id').value) $('g6Id').value = c.id || '';
  if(kind===6){
    $('g6Code').textContent = c.sensorCode || '—';
    const calsLeft = c.calsNeeded|0;
    $('g6CodeUse').textContent = !c.sessionStart ? '(no session: type it when the app starts the sensor)'
      : c.startMode===1 ? '(this session was started with a code)'
      : c.startMode===2 ? '(started without a code'+(calsLeft ? ': '+calsLeft+' calibration'+(calsLeft>1?'s':'')+' to go after warm-up)' : ')')
      : '(this session started before codes were simulated, or by the panel)';
  }
  if(kind===7) $('g7Pair').textContent = (c.name||'—')+(c.id? ', code '+c.id : '');
  $('cgmAdv').textContent = c.advertising ? 'Stop advertising' : 'Advertise now';
  $('cgmAnubis').checked = !!c.anubis;
  if(!cgmEdited.cgmBattery && document.activeElement!==$('cgmBattery')) $('cgmBattery').value = String(c.battery||0);
}
