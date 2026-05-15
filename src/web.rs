use crate::state::SharedState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{Html, Json},
    routing::{get, post},
    Router,
};
use std::sync::Arc;

pub async fn serve(state: Arc<SharedState>, port: u16) {
    let app = Router::new()
        .route("/", get(index_handler))
        .route("/api/state", get(api_handler))
        .route("/api/scan", post(toggle_scan))
        .route("/api/trade/:mint", post(trade_token))
        .with_state(state);

    let addr = format!("0.0.0.0:{}", port);
    println!("Dashboard: http://localhost:{}", port);

    match tokio::net::TcpListener::bind(&addr).await {
        Ok(listener) => {
            if let Err(e) = axum::serve(listener, app).await {
                eprintln!("Web server error: {}", e);
            }
        }
        Err(e) => {
            eprintln!("Web server bind failed: {}", e);
        }
    }
}

async fn index_handler() -> Html<&'static str> {
    Html(HTML)
}

async fn api_handler(State(state): State<Arc<SharedState>>) -> Json<serde_json::Value> {
    let empty = serde_json::json!({"error": "state locked"});
    match state.inner.read() {
        Ok(inner) => {
            let uptime = state.started.elapsed().as_secs();
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
            let cooldown = if inner.cooldown_until > now { inner.cooldown_until - now } else { 0u64 };
            Json(serde_json::json!({
                "uptime": uptime,
                "events_count": inner.events_count,
                "trades_count": inner.trades_count,
                "watchlist_count": inner.watchlist_count,
                "total_profit_est": inner.total_profit_est,
                "bitquery_connected": inner.bitquery_connected,
                "scan_enabled": inner.scan_enabled,
                "cooldown": cooldown,
                "pending": inner.pending_trade_mint.is_some(),
                "trade_phase": inner.trade_phase,
                "last_trade": inner.last_trade_result,
                "config": inner.config,
                "watchlist": inner.watchlist,
                "recent_trades": inner.recent_trades,
            }))
        }
        Err(_) => Json(empty),
    }
}

async fn toggle_scan(State(state): State<Arc<SharedState>>) -> Json<serde_json::Value> {
    if let Ok(mut inner) = state.inner.write() {
        inner.scan_enabled = !inner.scan_enabled;
        Json(serde_json::json!({"scan_enabled": inner.scan_enabled}))
    } else {
        Json(serde_json::json!({"error": "state locked"}))
    }
}

async fn trade_token(State(state): State<Arc<SharedState>>, Path(mint): Path<String>) -> Json<serde_json::Value> {
    if let Ok(mut inner) = state.inner.write() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        if inner.cooldown_until > now {
            return Json(serde_json::json!({"error": "cooldown", "wait": inner.cooldown_until - now}));
        }
        if inner.pending_trade_mint.is_some() {
            return Json(serde_json::json!({"error": "already trading"}));
        }
        inner.pending_trade_mint = Some(mint.clone());
        inner.trade_phase = "queued".into();
        inner.last_trade_result = None; // Clear old result
        Json(serde_json::json!({"status": "queued", "mint": mint}))
    } else {
        Json(serde_json::json!({"error": "state locked"}))
    }
}

const HTML: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<title>Pump Scanner — Live Trading</title>
<link href="https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&display=swap" rel="stylesheet">
<style>
*{margin:0;padding:0;box-sizing:border-box}
body{background:#0a0a12;color:#e0e0e0;font-family:'Inter',system-ui,sans-serif;padding:16px 20px;max-width:1280px;margin:auto}
h1{font-size:1.2rem;font-weight:700;color:#00e5b0;display:flex;align-items:center;gap:10px;margin-bottom:10px}
h1 .ver{font-size:.65rem;color:#555;font-weight:400}
.dot{width:10px;height:10px;border-radius:50%;display:inline-block}
.dot.on{background:#00e5b0;box-shadow:0 0 12px #00e5b055}
.dot.off{background:#ff4444;box-shadow:0 0 8px #ff444455}
.controls{display:flex;gap:8px;flex-wrap:wrap;margin:8px 0;align-items:center}
.controls .label{color:#555;font-size:.65rem;text-transform:uppercase;width:100%;margin-bottom:2px}
.btn{background:#12121e;border:1px solid #2a2a3a;color:#ccc;padding:7px 16px;border-radius:8px;font-size:.75rem;cursor:pointer;transition:all .2s;font-family:inherit}
.btn:hover{border-color:#555;transform:translateY(-1px)}
.btn.on{background:rgba(0,229,176,.12);color:#00e5b0;border-color:rgba(0,229,176,.3)}
.btn.off{background:rgba(255,68,68,.08);color:#ff5555;border-color:rgba(255,85,85,.3)}
.btn.trade{background:rgba(0,229,176,.1);color:#00e5b0;border-color:#00e5b0;font-weight:600}
.btn.trade:hover{background:rgba(0,229,176,.2);box-shadow:0 0 12px rgba(0,229,176,.15)}
.btn.trade:disabled{opacity:.3;cursor:not-allowed;transform:none}
.stats{display:grid;grid-template-columns:repeat(auto-fit,minmax(110px,1fr));gap:10px;margin:10px 0}
.card{background:#12121e;border:1px solid #1e1e30;border-radius:10px;padding:12px 14px}
.card .label{font-size:.6rem;color:#555;text-transform:uppercase;letter-spacing:.5px}
.card .value{font-size:1.05rem;font-weight:600;margin-top:3px}
.positive{color:#00e5b0}
.negative{color:#ff5555}

/* Trade progress overlay */
.trade-progress{margin:10px 0;padding:14px 18px;border-radius:10px;border:1px solid rgba(68,136,255,.3);background:rgba(68,136,255,.06);display:none}
.trade-progress.active{display:block;animation:pulse-border 2s infinite}
@keyframes pulse-border{0%,100%{border-color:rgba(68,136,255,.3)}50%{border-color:rgba(68,136,255,.7)}}
.trade-progress .phase{font-size:.85rem;font-weight:600;color:#4488ff;display:flex;align-items:center;gap:8px}
.trade-progress .phase .spinner{width:14px;height:14px;border:2px solid rgba(68,136,255,.3);border-top-color:#4488ff;border-radius:50%;animation:spin .8s linear infinite;display:inline-block}
@keyframes spin{to{transform:rotate(360deg)}}
.trade-progress .detail{font-size:.7rem;color:#666;margin-top:4px}

/* Result box */
.result-box{margin:8px 0;padding:12px 16px;border-radius:10px;border:1px solid;font-size:.78rem;display:none;animation:slideIn .3s ease}
@keyframes slideIn{from{opacity:0;transform:translateY(-8px)}to{opacity:1;transform:translateY(0)}}
.result-box.show{display:block}
.result-box.success{background:rgba(0,229,176,.06);border-color:rgba(0,229,176,.3);color:#00e5b0}
.result-box.rejected{background:rgba(255,68,68,.06);border-color:rgba(255,68,68,.3);color:#ff5555}
.result-box.error{background:rgba(255,170,0,.06);border-color:rgba(255,170,0,.3);color:#ffaa00}
.result-box.rug{background:rgba(255,68,68,.1);border-color:#ff4444;color:#ff4444}
.result-box .rlabel{font-size:.6rem;color:#666;text-transform:uppercase;margin-bottom:4px;letter-spacing:.5px}
.result-box .rerror{font-size:.7rem;color:#888;margin-top:6px;padding-top:6px;border-top:1px solid rgba(255,255,255,.06);word-break:break-all}

.section-title{font-size:.75rem;margin:14px 0 6px;color:#666;text-transform:uppercase;letter-spacing:.5px;font-weight:600}
table{width:100%;border-collapse:collapse;font-size:.73rem}
th{text-align:left;padding:6px 8px;color:#555;border-bottom:1px solid #1e1e30;font-weight:500;font-size:.65rem;text-transform:uppercase;letter-spacing:.3px}
td{padding:6px 8px;border-bottom:1px solid #0f0f1a}
tr:hover{background:rgba(255,255,255,.02)}
.clickable{cursor:pointer}
.clickable:hover{background:rgba(68,136,255,.05) !important}
.token{font-family:'Courier New',monospace;color:#888;font-size:.68rem}
.dex-pum{color:#d400d4;font-weight:600}
.dex-ray{color:#4488ff;font-weight:600}
.badge{display:inline-block;padding:2px 7px;border-radius:4px;font-size:.62rem;font-weight:600}
.badge.profitable{background:rgba(0,229,176,.1);color:#00e5b0;border:1px solid rgba(0,229,176,.25)}
.badge.watching{background:rgba(68,136,255,.1);color:#4488ff;border:1px solid rgba(68,136,255,.25)}
.badge.skipped{background:rgba(255,85,85,.1);color:#ff5555;border:1px solid rgba(255,85,85,.25)}
.footer{color:#333;font-size:.65rem;margin-top:24px;text-align:center}

/* Toast notifications */
.toast{position:fixed;top:16px;right:16px;padding:12px 20px;border-radius:10px;font-size:.78rem;z-index:1000;opacity:0;transform:translateX(100px);transition:all .4s;pointer-events:none;max-width:380px;font-family:inherit}
.toast.show{opacity:1;transform:translateX(0);pointer-events:auto}
.toast.success{background:rgba(0,229,176,.15);border:1px solid rgba(0,229,176,.4);color:#00e5b0;backdrop-filter:blur(12px)}
.toast.error{background:rgba(255,68,68,.15);border:1px solid rgba(255,68,68,.4);color:#ff5555;backdrop-filter:blur(12px)}
</style>
</head>
<body>
<h1><span class="dot" id="dot"></span> Pump Scanner <span class="ver">v0.5 — Live Trading</span></h1>

<div class="controls">
  <span class="label">Controls</span>
  <span class="btn off" id="btn-scan" onclick="toggleScan()">Scan OFF</span>
  <span id="cooldown-display"></span>
</div>

<div class="stats" id="stats"></div>

<!-- Trade Progress -->
<div class="trade-progress" id="trade-progress">
  <div class="phase"><span class="spinner"></span> <span id="phase-text">Preparing trade...</span></div>
  <div class="detail" id="phase-detail">Building transaction and checking safety...</div>
</div>

<!-- Last Trade Result -->
<div class="result-box" id="result"></div>

<div class="section-title">Watchlist</div>
<div id="watchlist"><p style="color:#444;font-size:.73rem">Scan is OFF. Click "Scan ON" to start.</p></div>

<div class="section-title">Recent Trades</div>
<div id="trades"><p style="color:#444;font-size:.73rem">No trades yet.</p></div>

<div class="footer">Pump Scanner v0.5 &mdash; Jito Atomic Arbitrage &mdash; 30s cooldown</div>

<div class="toast" id="toast"></div>

<script>
const PHASE_LABELS = {
  'idle': null,
  'queued': ['⏳ Trade Queued', 'Waiting for next processing cycle...'],
  'evaluating': ['🔍 Evaluating', 'Checking trade parameters and filters...'],
  'checking_profit': ['💰 Profit Check', 'Calculating fees and expected profit...'],
  'building_tx': ['🔧 Building TX', 'Constructing atomic arb transaction + safety check...'],
  'sending_to_jito': ['🚀 Sending to Jito', 'Submitting bundle to Jito block engine...'],
  'confirming': ['⏱ Confirming', 'Polling Jito for bundle confirmation...'],
};

function fmt(p){if(!p&&p!==0)return'-';if(p<0.000001)return p.toExponential(4);if(p<0.001)return p.toFixed(8);if(p<0.01)return p.toFixed(6);if(p<1)return p.toFixed(4);return p.toFixed(2)}
function age(s){let m=Math.floor(s/60),sec=s%60;return m?m+'m '+sec+'s':sec+'s'}

function showToast(msg, type) {
  const t = document.getElementById('toast');
  t.textContent = msg;
  t.className = 'toast ' + type + ' show';
  setTimeout(() => { t.className = 'toast'; }, 4000);
}

async function toggleScan(){
  let r=await fetch('/api/scan',{method:'POST'});
  if(!r.ok) { showToast('Server error: ' + r.status, 'error'); return; }
  let d=await r.json();
  let btn=document.getElementById('btn-scan');
  btn.className='btn '+(d.scan_enabled?'on':'off');
  btn.textContent=d.scan_enabled?'⚡ Scan ON':'Scan OFF';
  showToast(d.scan_enabled ? 'Scanner activated' : 'Scanner paused', 'success');
}

async function tradeToken(mint){
  const btn=event.target;btn.disabled=true;
  btn.innerHTML='<span style="display:inline-block;width:12px;height:12px;border:2px solid rgba(0,229,176,.3);border-top-color:#00e5b0;border-radius:50%;animation:spin .8s linear infinite"></span>';
  try {
    let r=await fetch('/api/trade/'+mint,{method:'POST'});
    if(!r.ok) { throw new Error('Server returned ' + r.status); }
    let d=await r.json();
    if(d.error==='cooldown'){btn.textContent='Wait';showToast('Cooldown: wait '+d.wait+'s','error');btn.disabled=false;return;}
    if(d.error==='already trading'){btn.textContent='Trading...';showToast('Trade already in progress','error');return;}
    if(d.error){btn.textContent='Error';showToast(d.error,'error');btn.disabled=false;return;}
    btn.textContent='Trading...';
    showToast('Trade queued for ' + mint.slice(0,8) + '...', 'success');
  } catch(e) {
    btn.textContent='Error';btn.disabled=false;
    showToast('Network error: ' + e.message, 'error');
  }
}

let pollInterval = 2000;
let lastRecentTrades = [];

async function viewTrade(idx) {
  const t = lastRecentTrades[idx];
  if(!t) return;
  const rx = document.getElementById('result');
  let rcls = 'result-box show';
  let icon = '❓';
  if(t.status==='Success'){rcls+=' success';icon='✅';}
  else if(t.status==='Rejected'){rcls+=' rejected';icon='❌';}
  else if(t.status==='Rug'){rcls+=' rug';icon='🛑';}
  else if(t.status==='Error'){rcls+=' error';icon='⚠️';}
  else if(t.status==='Pending'){rcls+=' error';icon='⏳';}
  
  rx.className = rcls;
  let main = '<div class="rlabel">'+icon+' '+t.status+'</div><b>'+t.mint+'</b> on '+t.dex+' | Gap: '+(t.gap_pct>=0?'+':'')+t.gap_pct.toFixed(2)+'% | P&L: '+(t.profit_sol>=0?'+':'')+t.profit_sol.toFixed(4)+' SOL | '+t.timestamp;
  let errHtml = t.error_reason ? '<div class="rerror">'+t.error_reason+'</div>' : '';
  rx.innerHTML = main + errHtml;
  rx.scrollIntoView({behavior:'smooth',block:'nearest'});
}

async function refresh(){
try{
  let r=await fetch('/api/state');
  if(!r.ok) { throw new Error('Server returned ' + r.status); }
  let d=await r.json();
  let dot=document.getElementById('dot');dot.className=d.bitquery_connected?'dot on':'dot off';
  let scanBtn=document.getElementById('btn-scan');
  scanBtn.className='btn '+(d.scan_enabled?'on':'off');
  scanBtn.textContent=d.scan_enabled?'⚡ Scan ON':'Scan OFF';

  let cooldown=d.cooldown||0;
  let cdEl=document.getElementById('cooldown-display');
  if(cooldown>0){cdEl.innerHTML='<span class="btn off" style="cursor:default;font-size:.7rem">⏱ '+cooldown+'s</span>'}else{cdEl.innerHTML=''}

  // Adaptive polling: faster when trade is in progress
  let isTrading = d.pending || (d.trade_phase && d.trade_phase !== 'idle');
  pollInterval = isTrading ? 500 : 2000;

  // Stats
  document.getElementById('stats').innerHTML=
    '<div class="card"><div class="label">Status</div><div class="value">'+(d.bitquery_connected?'<span class="positive">● Live</span>':'<span class="negative">● Off</span>')+'</div></div>'+
    '<div class="card"><div class="label">Uptime</div><div class="value">'+age(d.uptime)+'</div></div>'+
    '<div class="card"><div class="label">Events</div><div class="value">'+d.events_count+'</div></div>'+
    '<div class="card"><div class="label">Watchlist</div><div class="value">'+d.watchlist_count+'</div></div>'+
    '<div class="card"><div class="label">Trades</div><div class="value">'+d.trades_count+'</div></div>'+
    '<div class="card"><div class="label">P&amp;L</div><div class="value '+(d.total_profit_est>=0?'positive':'negative')+'">'+(d.total_profit_est>=0?'+':'')+d.total_profit_est.toFixed(4)+' SOL</div></div>';

  // Trade progress
  let tp = document.getElementById('trade-progress');
  let phase = d.trade_phase || 'idle';
  if (phase !== 'idle' && PHASE_LABELS[phase]) {
    tp.className = 'trade-progress active';
    document.getElementById('phase-text').textContent = PHASE_LABELS[phase][0];
    document.getElementById('phase-detail').textContent = PHASE_LABELS[phase][1];
  } else {
    tp.className = 'trade-progress';
  }

  // Last trade result
  let res=d.last_trade;
  let rx=document.getElementById('result');
  if(res){
    let rcls='result-box show';
    let icon='';
    if(res.status==='Success'){rcls+=' success';icon='✅';}
    else if(res.status==='Rejected'){rcls+=' rejected';icon='❌';}
    else if(res.status==='Rug'){rcls+=' rug';icon='🛑';}
    else if(res.status==='Error'){rcls+=' error';icon='⚠️';}
    else if(res.status==='Pending'){rcls+=' error';icon='⏳';}
    else{rcls+=' error';icon='❓';}
    rx.className=rcls;
    let main='<div class="rlabel">'+icon+' '+res.status+'</div><b>'+res.token+'</b> on '+res.dex+' | Gap: '+(res.gap_pct>=0?'+':'')+res.gap_pct.toFixed(2)+'% | P&L: '+(res.profit_sol>=0?'+':'')+res.profit_sol.toFixed(4)+' SOL | '+res.time;
    let errHtml = res.error_reason ? '<div class="rerror">'+res.error_reason+'</div>' : '';
    rx.innerHTML = main + errHtml;
  } else {
    rx.className = 'result-box';
  }

  // Watchlist table
  if(d.watchlist&&d.watchlist.length){
    let canTrade=!d.pending&&cooldown==0&&phase==='idle';
    let rows=d.watchlist.map(t=>{
      let isRug=t.status.includes('RUG')||t.status.includes('rug');
      let btnHtml=canTrade&&!isRug?'<button class="btn trade" onclick="tradeToken(\''+t.mint+'\')">Trade</button>':'';
      if(d.pending&&t.mint===d.pending_mint) btnHtml='<span style="color:#4488ff;font-size:.7rem">Trading...</span>';
      let badgeClass='watching';let badgeText=t.status;
      if(isRug){badgeClass='rug';badgeText='🛑 RUG'}
      else if(t.arb_pct>0.5){badgeClass='profitable';badgeText='⚡'+t.arb_pct.toFixed(1)+'%'}
      else if(t.arb_pct>-50){badgeClass='watching';badgeText='◇ Watch'}
      else{badgeClass='skipped';badgeText='✕ Skip'}
      return '<tr><td class="token">'+t.mint_short+'</td><td class="dex-'+t.dex.toLowerCase().slice(0,3)+'">'+t.dex+'</td><td style="color:'+(t.arb_pct>=0?'#00e5b0':'#ff5555')+'">'+(t.arb_pct>=0?'+':'')+t.arb_pct.toFixed(1)+'%</td><td>'+(t.price_change_pct>=0?'+':'')+t.price_change_pct.toFixed(1)+'%</td><td>'+fmt(t.pump_price)+'</td><td>'+fmt(t.current_dex_price)+'</td><td>'+age(t.age_secs)+'</td><td><span class="badge '+badgeClass+'">'+badgeText+'</span></td><td>'+btnHtml+'</td></tr>';
    }).join('');
    document.getElementById('watchlist').innerHTML='<table><tr><th>Token</th><th>DEX</th><th>Arb%</th><th>Δ%</th><th>Pump$</th><th>DEX$</th><th>Age</th><th>Status</th><th>Action</th></tr>'+rows+'</table>';
  }else{
    document.getElementById('watchlist').innerHTML='<p style="color:#444;font-size:.73rem">'+(d.scan_enabled?'Scanning for migrations...':'Scan is OFF. Click "Scan ON" to start.')+'</p>';
  }

  // Recent trades
  if(d.recent_trades&&d.recent_trades.length){
    lastRecentTrades = d.recent_trades;
    let rows=d.recent_trades.slice(0,8).map((t, i)=>{
      let sc=t.status==='Success'?'positive':t.status==='Rejected'||t.status==='Error'?'negative':'';
      return '<tr class="clickable" onclick="viewTrade('+i+')"><td>#'+t.id+'</td><td class="token">'+t.mint+'</td><td class="dex-'+t.dex.toLowerCase().slice(0,3)+'">'+t.dex+'</td><td style="color:'+(t.gap_pct>=0?'#00e5b0':'#ff5555')+'">'+(t.gap_pct>=0?'+':'')+t.gap_pct.toFixed(2)+'%</td><td class="'+(t.profit_sol>=0?'positive':'negative')+'">'+(t.profit_sol>=0?'+':'')+t.profit_sol.toFixed(4)+'</td><td><span class="badge '+(t.status==='Success'?'profitable':t.status==='Rejected'?'skipped':'watching')+'">'+t.status+'</span></td></tr>';
    }).join('');
    document.getElementById('trades').innerHTML='<table><tr><th>#</th><th>Token</th><th>DEX</th><th>Gap</th><th>P&L</th><th>Status</th></tr>'+rows+'</table>';
  }
}catch(e){
  document.getElementById('stats').innerHTML='<div class="card"><div class="label">Connection Error</div><div class="value negative">'+e.message+'</div></div>';
}
}

// Adaptive polling
function scheduleRefresh() {
  refresh().then(() => setTimeout(scheduleRefresh, pollInterval));
}
scheduleRefresh();
</script>
</body>
</html>"##;
