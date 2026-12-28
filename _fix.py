import json

R = r"C:\Users\glito\Desktop\hyperservices"
for code, txt in (("en", "Back"), ("fr", "Retour"), ("de", "Zurück")):
    p = f"{R}\\locales\\{code}.json"
    d = json.load(open(p, encoding="utf-8"))
    d["settings.back"] = txt
    open(p, "w", encoding="utf-8", newline="").write(json.dumps(d, ensure_ascii=False, indent=2) + "\n")

p = f"{R}\\src\\main.rs"
t = open(p, encoding="utf-8", newline="").read()
old = '.button(format!("←  {}", tr("settings.back")))'
assert t.count(old) == 1
t = t.replace(old, '.button(tr("settings.back"))')
open(p, "w", encoding="utf-8", newline="").write(t)
print("OK")
