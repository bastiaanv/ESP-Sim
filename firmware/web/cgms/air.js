/* The CareSens Air's box. */
function airNew(){
  const body = {command:'cgmNew', kind:10, serial:$('airSerialIn').value.trim().toUpperCase()};
  const pin = $('airPinIn').value.trim(); if(pin) body.pin = +pin;
  if($('airReplayIn').checked){ body.replay = true; body.ahead = Math.max(0, Math.min(143, +$('airAheadIn').value|0)); }
  cgmSend(body, 'Started a CareSens Air (simulated)');
}
$('airNew').onclick = ()=>{ if(!sure('Start a new CareSens Air? The bond and the records start again.')) return; airNew(); };
$('airPinSet').onclick = ()=>cgmSend({command:'airPin', pin:+$('airPinIn').value.trim()}, 'PIN set');
$('airRulesSet').onclick = ()=>{ ['airChangesIn','airConnsIn','airPrevIn','airSameIn'].forEach(i=>cgmEdited[i]=false);
  cgmSend({command:'airRules', deviceChanges:+$('airChangesIn').value, maxConns:+$('airConnsIn').value,
    refusePrevious:$('airPrevIn').checked, sameRepairCounts:$('airSameIn').checked}, 'Bond rules applied'); };
['airPrevIn','airSameIn'].forEach(i=>$(i).onchange=()=>$('airRulesSet').onclick());
function airBeh(done){ ['airSwIn','airHsIn','airAcceptStartIn','airAcceptTimeIn','airPushIn'].forEach(i=>cgmEdited[i]=false);
  cgmSend({command:'airBehaviour', sw:+$('airSwIn').value, handshakeResult:+$('airHsIn').value,
    acceptStart:$('airAcceptStartIn').checked, acceptTime:$('airAcceptTimeIn').checked, pushHeld:$('airPushIn').checked}, done); }
$('airBehSet').onclick = ()=>airBeh('Behaviour applied');
$('airNoValueIn').onchange = ()=>{ cgmEdited.airNoValueIn=false; cgmSend({command:'airNoValue', on:$('airNoValueIn').checked}, 'No value set'); };
$('airHangUpIn').onchange = ()=>{ cgmEdited.airHangUpIn=false; cgmSend({command:'airHangUp', on:$('airHangUpIn').checked}, 'Hang-up set'); };
$('airBurstIn').onchange = ()=>{ cgmEdited.airBurstIn=false; cgmSend({command:'airBurst', on:$('airBurstIn').checked}, 'Advertising set'); };
['airAcceptStartIn','airAcceptTimeIn','airPushIn'].forEach(i=>$(i).onchange=()=>airBeh('Behaviour applied'));
['airGapIn','airCrcIn','airEndIn'].forEach(i=>$(i).onchange=()=>{ ['airGapIn','airCrcIn','airEndIn'].forEach(j=>cgmEdited[j]=false);
  cgmSend({command:'airSwitches', gap:$('airGapIn').checked, crcError:$('airCrcIn').checked, ended:$('airEndIn').checked}, 'Switches set'); });
$('airForget').onclick = ()=>{ if(sure('Empty the bond slot? The holder must pair again.')) cgmSend({command:'airForgetBond'}, 'Bond slot emptied'); };
$('airForgetAll').onclick = ()=>{ if(sure('Empty the bond slot and reset the device-change counter?')) cgmSend({command:'airForgetBond', resetChanges:true}, 'Bond slot and counter reset'); };
$('airReset').onclick = ()=>{ if(sure('Send a transmitter reset (CD 02) and forget the bond?')) cgmSend({command:'airReset'}, 'Transmitter reset sent'); };
$('airKeySet').onclick = ()=>{ const k=$('airKeyIn').value; $('airKeyIn').value='';
  cgmSend({command:'airKey', key:k}, k ? 'App key saved' : 'App key cleared'); };
function showAir(a, now){
  $('airSerial').textContent = a.serial+' ('+a.name+')';
  $('airPin').textContent = a.pin;
  drawAirCode(a);
  $('airBond').textContent = (a.bonded ? 'held by '+a.bondPeer : 'empty: the next central to pair takes it')
    +' · '+a.conns+' of '+a.maxConns+' connected'+(a.lastBond ? ' · last: '+a.lastBond+' ('+ago(now-a.lastBondT)+' ago)' : '');
  $('airChanges').textContent = a.changesUsed+' of '+a.deviceChanges+' used'+(a.previous ? ', '+a.previous+' earlier holder(s)' : '');
  const ks = {none:'no C0 01 yet', passed:'passed', failed:'FAILED (no records on that link)', skipped:'skipped: no key entered', legacy:'none (software below 1.4)'};
  $('airKeyState').textContent = (ks[a.keyCheck]||a.keyCheck)+' · key '+(a.keySet ? 'set' : 'not set');
  $('airRecords').textContent = a.stored ? a.stored+' stored, '+a.firstSeq+' to '+a.lastSeq : 'none yet';
  $('airValues').textContent = a.replay ? 'replaying the built-in recording ('+a.replayRecords+' records)' : 'synthetic (from the glucose below)';
  $('airExpected').textContent = a.expected ? (a.expected.show+' for record '+a.expected.seq+' (the driver\u2019s calculation); calibration '+a.expected.calibration) : (a.replay ? 'not in this recording' : 'not known: synthetic values follow a made-up mapping, not the sensor\u2019s calculation');
  $('airReplayRow').hidden = !a.replayAvailable;
  $('airReplayNote').hidden = !a.replay;
  $('airClock').textContent = (a.clockSynced ? 'synced (C3 02)' : 'not synced: seconds since start')+(a.started ? ' · started (C0 02)' : '');
  $('airGuard').textContent = a.guardCount ? a.guardCount+': '+a.guardLast : 'nothing refused';
  const set=(id,v)=>{ if(!cgmEdited[id] && document.activeElement!==$(id)){ const e=$(id); if(e.type==='checkbox') e.checked=v; else e.value=v; } };
  set('airChangesIn', a.deviceChanges); set('airConnsIn', String(a.maxConns)); set('airPrevIn', a.refusePrevious); set('airSameIn', a.sameRepairCounts);
  set('airSwIn', a.sw.replace('.','')); set('airHsIn', String(a.handshakeResult)); set('airAcceptStartIn', a.acceptStart);
  set('airAcceptTimeIn', a.acceptTime); set('airPushIn', a.pushHeld); set('airHangUpIn', a.hangUp); set('airNoValueIn', a.noValue); set('airBurstIn', a.burst); $('airBurstSec').textContent = a.burst ? '(at second '+a.burstSecond+')' : ''; set('airGapIn', a.gap); set('airCrcIn', a.crcError); set('airEndIn', a.ended);
}

/* The simulated sensor's package code, to scan in an app's setup in place of
   typing the serial and PIN: the GS1 layout an Air's box carries, with a made-up
   sensor code and the sensor info's expiry. Only a 12-character serial fits it. */
let airCodeOf = '';
function drawAirCode(a){
  const cv = $('airCode'), note = $('airCodeNote');
  const grid = a.serial && a.serial.length===12 && /^\d{6}$/.test(a.pin)
    ? dataMatrix26([null, '17991231', '21'+a.serial, null, '240'+a.pin, null, '250ESPSIM0000000000']) : null;
  cv.hidden = !grid;
  note.textContent = grid ? 'Scan it in the app\u2019s sensor setup instead of typing the serial and PIN. Made up, like the sensor.'
    : 'none: the package code needs a 12-character serial';
  if(!grid || airCodeOf===a.serial+a.pin) return;
  airCodeOf = a.serial+a.pin;
  const q = 2, n = grid.length, s = Math.floor(cv.width/(n+2*q)), o = Math.floor((cv.width-n*s)/2), g = cv.getContext('2d');
  g.fillStyle = '#fff'; g.fillRect(0, 0, cv.width, cv.height);
  g.fillStyle = '#000';
  grid.forEach((row, y)=>row.forEach((on, x)=>{ if(on) g.fillRect(o+x*s, o+y*s, s, s); }));
}
/* A GS1 data matrix (ECC 200, 26 x 26: 44 data and 28 check codewords) for the
   Air's package code, as an app's setup scan reads it: FNC1, then (17) expiry,
   (21) serial, (240) PIN, (250) sensor code. Returns rows of 0/1, or null when
   the text does not fit. parts: strings, with null for an FNC1. */
function dataMatrix26(parts){
  const cw = [];
  for(const p of parts){
    if(p===null){ cw.push(232); continue; }
    for(let i=0;i<p.length;i++){
      const a=p.charCodeAt(i), b=p.charCodeAt(i+1);
      if(a>=48&&a<=57&&b>=48&&b<=57){ cw.push(130+(a-48)*10+(b-48)); i++; }
      else if(a<128) cw.push(a+1); else return null;
    }
  }
  const DATA=44, ECC=28, N=24;
  if(cw.length>DATA) return null;
  if(cw.length<DATA) cw.push(129);
  while(cw.length<DATA){ const v=129+((149*(cw.length+1))%253)+1; cw.push(v>254?v-254:v); }
  /* Reed-Solomon over GF(256), polynomial 0x12D, roots 2^1..2^28. */
  const exp=new Uint8Array(510), log=new Uint8Array(256);
  for(let i=0,x=1;i<255;i++){ exp[i]=exp[i+255]=x; log[x]=i; x<<=1; if(x&256) x^=0x12d; }
  const mul=(a,b)=> a&&b ? exp[log[a]+log[b]] : 0;
  let gen=[1];
  for(let i=1;i<=ECC;i++){ const g=new Array(gen.length+1).fill(0);
    for(let j=0;j<gen.length;j++){ g[j]^=gen[j]; g[j+1]^=mul(gen[j],exp[i]); } gen=g; }
  const rem=new Array(ECC).fill(0);
  for(const d of cw){ const f=d^rem[0]; rem.shift(); rem.push(0); for(let j=0;j<ECC;j++) rem[j]^=mul(gen[j+1],f); }
  const all=cw.concat(rem);
  /* Module placement (ISO/IEC 16022 annex F) in the 24 x 24 mapping matrix. */
  const m=new Int8Array(N*N).fill(-1);
  const mod=(r,c,k,bit)=>{ if(r<0){ r+=N; c+=4-((N+4)%8); } if(c<0){ c+=N; r+=4-((N+4)%8); } m[r*N+c]=(all[k-1]>>(8-bit))&1; };
  const utah=(r,c,k)=>{ mod(r-2,c-2,k,1); mod(r-2,c-1,k,2); mod(r-1,c-2,k,3); mod(r-1,c-1,k,4); mod(r-1,c,k,5); mod(r,c-2,k,6); mod(r,c-1,k,7); mod(r,c,k,8); };
  const corner=(k,p)=>p.forEach((rc,i)=>mod(rc[0],rc[1],k,i+1));
  let k=1,r=4,c=0;
  do{
    if(r===N&&c===0) corner(k++,[[N-1,0],[N-1,1],[N-1,2],[0,N-2],[0,N-1],[1,N-1],[2,N-1],[3,N-1]]);
    if(r===N-2&&c===0&&N%4) corner(k++,[[N-3,0],[N-2,0],[N-1,0],[0,N-4],[0,N-3],[0,N-2],[0,N-1],[1,N-1]]);
    if(r===N-2&&c===0&&N%8===4) corner(k++,[[N-3,0],[N-2,0],[N-1,0],[0,N-2],[0,N-1],[1,N-1],[2,N-1],[3,N-1]]);
    if(r===N+4&&c===2&&!(N%8)) corner(k++,[[N-1,0],[N-1,N-1],[0,N-3],[0,N-2],[0,N-1],[1,N-3],[1,N-2],[1,N-1]]);
    do{ if(r<N&&c>=0&&m[r*N+c]<0) utah(r,c,k++); r-=2; c+=2; }while(r>=0&&c<N);
    r+=1; c+=3;
    do{ if(r>=0&&c<N&&m[r*N+c]<0) utah(r,c,k++); r+=2; c-=2; }while(r<N&&c>=0);
    r+=3; c+=1;
  }while(r<N||c<N);
  if(m[N*N-1]<0){ m[N*N-1]=m[N*N-N-2]=1; }
  /* The finder: a solid left and bottom edge, alternating top and right. */
  const S=N+2, out=[];
  for(let y=0;y<S;y++){ const row=[];
    for(let x=0;x<S;x++){
      row.push(x===0||y===S-1 ? 1 : y===0 ? (x+1)%2 : x===S-1 ? y%2 : (m[(y-1)*N+(x-1)]>0?1:0)); }
    out.push(row); }
  return out;
}
/* What a replaying Air is sending, for the places that show a glucose: null when
   it is not replaying (then the glucose model's value is what is sent). */
function airSent(c){
  const a = c && c.kind===10 && c.air;
  if(!a || !a.replay) return null;
  if(!a.expected) return {big:'—', words:'not in the recording', text:'replaying a recording that does not say what an app should show'};
  const m = /^(\d+) mg\/dL$/.exec(a.expected.show);
  return m ? {big:m[1], words:a.expected.show, text:'mg/dL: what an app should show for record '+a.expected.seq+' of the recording'}
           : {big:'—', words:a.expected.show, text:a.expected.show+': what an app should show for record '+a.expected.seq+' of the recording'};
}
