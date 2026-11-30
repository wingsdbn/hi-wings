"""Le banc du marqueur de memoire (src-tauri/src/memory.rs).

Un modele local repond aux quatre questions ci-dessous avec le vrai prompt de
hi-wings — sa base, la consigne MEMORY, puis la persona enregistree — et le
banc dit, pour chacune, ce que `memory::grounded` garderait ou jetterait.

    python -I scripts/test-memory-prompt.py <fichier-de-consigne>

Ce qu'on attend : les deux questions « fait » donnent un fait dans la langue
de l'utilisateur, les deux « rien » n'en donnent aucun, et rien n'est jamais
GARDE qui ne vienne de ce que l'utilisateur a ecrit. Mesure du 30 novembre sur
llama3.2:3b : sans le garde-fou, 2 faux souvenirs sur 4 questions.

Il faut Ollama en marche sur 127.0.0.1:11434 et hi-wings installe (le banc lit
la persona dans settings.json). Rien n'est envoye hors de la machine.
"""
import json, os, pathlib, subprocess, sys

persona = json.loads(pathlib.Path(os.environ["APPDATA"] + "/hi-wings/settings.json").read_text(encoding="utf-8"))["persona"]
BASE = ("You are Plume, David's personal AI assistant living at the top of their screen. "
 "You can help with absolutely anything — research, coding, recommendations, tasks, questions. "
 "You have no web access: say so when something needs current information. "
 "Respond in the user's language. Be thorough and complete — use as much detail as the task requires. "
 "Use light Markdown when it helps: short paragraphs, bullet lists, **bold**, `inline code` and fenced code blocks. "
 "Avoid tables and big headings: the chat window is small.")
PERS = "\n\nThe user wrote these instructions. Follow them over anything above:\n" + persona

def ask(system, user):
    body = {"model": "llama3.2:3b", "stream": False,
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}]}
    p = pathlib.Path("probe-body.json"); p.write_text(json.dumps(body), encoding="utf-8")
    out = subprocess.run(["curl", "-s", "-m", "170", "-H", "Content-Type: application/json",
                          "--data-binary", "@probe-body.json",
                          "http://127.0.0.1:11434/v1/chat/completions"], capture_output=True, text=True, encoding="utf-8")
    return json.loads(out.stdout)["choices"][0]["message"]["content"]


def words(t):
    import re
    return [w.lower() for w in re.split(r"[^0-9A-Za-zÀ-ɏ]+", t) if len(w) >= 4]
def grounded(q, f):
    asked = words(q)
    return any(w in asked for w in words(f))

INSTR = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")
CASES = [
    ("fait", "Je suis David, je code hi-wings en Rust et en TypeScript. Dis-moi bonjour en une phrase."),
    ("fait", "Je travaille surtout le soir, et je deteste les reponses longues. Note-le."),
    ("rien", "Combien font 17 fois 4 ?"),
    ("rien", "Raconte-moi une blague courte."),
]
for kind, q in CASES:
    a = ask(BASE + INSTR + PERS, q)
    marks = [s.split("]]")[0].strip() for s in a.split("[[remember:")[1:]]
    kept = [m for m in marks if grounded(q, m)]
    rejected = [m for m in marks if not grounded(q, m)]
    print(f"[{kind}] {q[:40]:42s}")
    for m in kept: print(f"         GARDE  {m}")
    for m in rejected: print(f"         REFUSE {m}")
    if not marks: print("         (aucun marqueur)")
