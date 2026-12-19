//! Минимальная автономная страница без внешних ресурсов.
const INDEX_TEMPLATE: &str = r#"<!doctype html>
<html lang="{{lang}}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>FoxyDrop</title>
<style>
*{box-sizing:border-box}
body{margin:0;min-height:100vh;min-height:100svh;padding:12px 0;display:flex;justify-content:center;align-items:center;background:#f5f6f8;font:16px system-ui,sans-serif;color:#273142}
main{text-align:center;background:white;padding:clamp(20px,4vh,38px) clamp(12px,4vw,24px);border-radius:16px;box-shadow:0 5px 28px #0001;width:min(92vw,400px);min-width:0}
h1{font-size:28px;margin:0 0 22px}
button{background:#ff6600;color:white;border:0;border-radius:8px;padding:14px 24px;font:600 17px system-ui;cursor:pointer;max-width:100%;overflow-wrap:anywhere}
button:disabled{opacity:.55;cursor:wait}
label{display:flex;justify-content:center;align-items:center;gap:8px;margin:16px 0;font-size:15px;line-height:1.4;text-align:left}
#batch{flex:none;width:18px;height:18px;margin:0;accent-color:#e05a00}
.actions{display:flex;flex-wrap:wrap;gap:12px}
.actions button{flex:1 1 7em;padding:13px 10px}
#clear{background:#ebeff4;color:#344054}
#status,#report{overflow-wrap:anywhere;white-space:pre-line}
#status:not(:empty){margin:18px 0 8px;font-size:15px;font-weight:600}
#report{font-size:14px;line-height:1.5;text-align:left;max-height:35vh;overflow:auto}
small{color:#667085;display:block;margin-top:14px}
</style></head><body><main><h1>FoxyDrop</h1><input type="file" id="file" multiple accept=".gpx,.ms,.plt,.kml,.wpt,.fit,.trk" hidden>
<button id="pick">{{pick}}</button>
<label><input id="batch" type="checkbox"> {{batch}}</label>
<div class="actions">
  <button id="send" hidden>{{send}}</button>
  <button id="clear" hidden>{{clear}}</button>
</div>
<div id="status" role="status" aria-live="polite"></div><div id="report"></div><small>GPX · MS · PLT · KML · WPT · FIT · TRK</small></main>
<script>
const el=id=>document.getElementById(id);
const file=el('file'), pick=el('pick'), batch=el('batch'), send=el('send'), reset=el('clear');
const info=el('status'), report=el('report');
let queue=[], busy=false;
function refresh(){
  pick.disabled=busy;
  batch.disabled=busy||queue.length>0;
  send.hidden=reset.hidden=busy||!queue.length;
  pick.textContent=batch.checked?'{{add}}':'{{pick}}';
}
pick.onclick=()=>file.click();
batch.onchange=refresh;
reset.onclick=()=>{queue=[];info.textContent=report.textContent='';refresh();};
file.onchange=()=>{
  if(busy||!file.files.length)return;
  queue.push(...Array.from(file.files));
  file.value='';
  if(!batch.checked)return upload();
  report.textContent=queue.map(f=>f.name).join('\n');
  info.textContent='{{queued}} '+queue.length;
  refresh();
};
async function upload(){
  if(busy||!queue.length)return;
  busy=true;
  const files=queue;queue=[];
  refresh();
  report.textContent='';
  let done=0, attempted=0;
  try {
    for(const [index,item] of files.entries()){
      attempted++;
      info.textContent='{{loading}} '+(index+1)+' / '+files.length+' · '+item.name;
      const data=new FormData();data.append('file',item);
      try {
        const res=await fetch('/upload/{{run}}',{method:'POST',body:data,cache:'no-store',redirect:'error'});
        if(res.status===404){
          report.textContent+='✗ '+item.name+' — {{reload}}\n';
          break;
        }
        const json=await res.json();
        if(res.ok)done++;
        report.textContent+=(res.ok?'✓ ':'✗ ')+item.name+' — '+(json.message||'{{failed}}')+'\n';
        if(!res.ok&&res.status!==400&&res.status!==413&&res.status!==415)break;
      }catch(_){
        report.textContent+='✗ '+item.name+' — {{failed}}\n';
        break;
      }
    }
  }finally{
    if(attempted<files.length)report.textContent+='{{pending}} '+files.slice(attempted).map(f=>f.name).join(', ');
    info.textContent='{{sent}} '+done+' / '+files.length;
    busy=false;refresh();
  }
}
send.onclick=upload;
</script></body></html>"#;


/// FoxyDrop uses translations supplied by the owning desktop application.
pub fn render(locale: super::Locale, run: &str) -> String {
    let en = (locale.language)() == "en";
    INDEX_TEMPLATE
        .replace("{{run}}", run)
        .replace("{{batch}}", if en { "Collect files before sending" } else { "Собрать файлы перед отправкой" })
        .replace("{{add}}", if en { "Add files" } else { "Добавить файлы" })
        .replace("{{send}}", if en { "Send" } else { "Отправить" })
        .replace("{{clear}}", if en { "Clear" } else { "Очистить" })
        .replace("{{queued}}", if en { "Selected" } else { "Выбрано" })
        .replace("{{pending}}", if en { "Not sent" } else { "Не отправлялись" })
        .replace("{{reload}}", if en { "Server restarted. Reload the page." } else { "Сервер перезапущен. Обновите страницу." })
        .replace("{{sent}}", if en { "Sent" } else { "Отправлено" })
        .replace("{{lang}}", (locale.language)())
        .replace("{{pick}}", locale.text("msg_0418"))
        .replace("{{loading}}", locale.text("msg_0419"))
        .replace("{{failed}}", locale.text("msg_0415"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn page_uses_the_caller_locale() {
        let en = super::render(super::super::test_locale(), "test");
        let other = super::render(super::super::Locale {
            language: || "ru",
            translate: |key| match key {
                "msg_0418" => "Pick-localized",
                "msg_0419" => "Loading-localized",
                "msg_0415" => "Failure-localized",
                _ => key,
            },
        }, "test");
        assert!(en.contains("multiple"));
        assert!(en.contains("/upload/test"));
        assert!(en.contains("lang=\"en\""));
        assert!(en.contains("Upload file"));
        assert!(other.contains("lang=\"ru\""));
        assert!(other.contains("Pick-localized"));
        assert!(other.contains("Loading-localized"));
        assert!(other.contains("Failure-localized"));
        assert!(!other.contains("{{"));
    }

    #[test]
    fn picker_accepts_and_displays_fit_and_trk() {
        assert!(super::INDEX_TEMPLATE.contains("accept=\".gpx,.ms,.plt,.kml,.wpt,.fit,.trk\""));
        assert!(super::INDEX_TEMPLATE.contains("WPT · FIT · TRK"));
    }
}
