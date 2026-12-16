//! Минимальная автономная страница без внешних ресурсов.
const INDEX_TEMPLATE: &str = r#"<!doctype html>
<html lang="{{lang}}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>FoxyDrop</title>
<style>
*{box-sizing:border-box}body{margin:0;min-height:100vh;display:flex;justify-content:center;align-items:center;background:#f5f6f8;font:16px system-ui,sans-serif;color:#273142}
main{text-align:center;background:white;padding:38px 24px;border-radius:16px;box-shadow:0 5px 28px #0001;width:min(92vw,400px)}
h1{font-size:28px;margin:0 0 26px}button{background:#ff6600;color:white;border:0;border-radius:8px;padding:14px 30px;font:600 17px system-ui;cursor:pointer}button:disabled{opacity:.55;cursor:wait}
#status{min-height:28px;margin-top:20px;font-size:15px}small{color:#667085;display:block;margin-top:14px}
</style></head><body><main><h1>FoxyDrop</h1><input type="file" id="file" accept=".gpx,.ms,.plt,.kml,.wpt,.fit,.trk" hidden>
<button id="pick">{{pick}}</button><div id="status" role="status" aria-live="polite"></div><small>GPX · MS · PLT · KML · WPT · FIT · TRK</small></main>
<script>
const file=document.getElementById('file'), button=document.getElementById('pick'), status=document.getElementById('status');
let clearTimer;
button.onclick=()=>file.click();
file.onchange=async()=>{
  if(!file.files.length)return;
  clearTimeout(clearTimer); button.disabled=true; status.textContent='{{loading}}';
  try {
    const data=new FormData(); data.append('file',file.files[0]);
    const res=await fetch('/upload',{method:'POST',body:data,cache:'no-store'});
    const json=await res.json();
    status.textContent=json.message||'{{failed}}';
  }catch(_){status.textContent='{{failed}}';}
  finally{file.value='';button.disabled=false;clearTimer=setTimeout(()=>status.textContent='',3000);}
};
</script></body></html>"#;


/// FoxyDrop uses translations supplied by the owning desktop application.
pub fn render(locale: super::Locale) -> String {
    INDEX_TEMPLATE
        .replace("{{lang}}", (locale.language)())
        .replace("{{pick}}", locale.text("msg_0418"))
        .replace("{{loading}}", locale.text("msg_0419"))
        .replace("{{failed}}", locale.text("msg_0415"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn page_uses_the_caller_locale() {
        let en = super::render(super::super::test_locale());
        let other = super::render(super::super::Locale {
            language: || "ru",
            translate: |key| match key {
                "msg_0418" => "Pick-localized",
                "msg_0419" => "Loading-localized",
                "msg_0415" => "Failure-localized",
                _ => key,
            },
        });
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
