# Traductions de HyperServices / HyperServices translations

Chaque langue = un fichier `<code>.json` (ex. `de.json`, `es.json`, `it.json`, `pt.json`).
Each language = one `<code>.json` file.

## Format (FIXE / FIXED)

Un seul objet JSON **plat** : `"clé": "texte"`. Pas d'imbrication, pas de tableaux, pas de commentaires.
A single **flat** JSON object: `"key": "text"`. No nesting, no arrays, no comments.

Les deux premières entrées décrivent la langue / the first two entries describe the language:

```json
{
  "_language_code": "de",
  "_language_name": "Deutsch",
  "state.stopped": "Beendet"
}
```

## Règles / Rules

1. **Ne jamais modifier les clés** (partie gauche) ni leur ordre. / Never change the keys or their order.
2. Ne traduire que les valeurs (partie droite). / Translate only the values.
3. Garder tels quels les marqueurs entre accolades : `{name}`, `{count}`, `{total}`, `{error}`, `{path}`, `{code}`.
   Keep the `{placeholders}` exactly as they are (they may move inside the sentence).
4. Garder `%1%`, `/fail=%1%`, `…`, `« »` ou les équivalents typographiques de la langue.
5. Même nombre de clés que `en.json`. Une clé manquante s'affiche en anglais.
6. `_language_code` = code ISO 639-1 en minuscules (de, es, it…), identique au nom du fichier.
7. Fichier encodé en UTF-8.

## Ajouter une langue / Adding a language

- **Sans recompiler** : copier le fichier dans un dossier `locales/` à côté de `hyperservices.exe`. Il apparaît dans
  le menu ⋮ → Langue au prochain lancement.
- **Intégrée à l'exe** : ajouter le fichier ici puis une ligne dans `BUILTIN` (`src/i18n.rs`).

## Prompt à donner à ChatGPT / Prompt for ChatGPT

> Translate the VALUES of the attached JSON file (en.json) into <LANGUAGE>. Return ONLY the JSON file, same keys, same
> order, same structure (flat object, no nesting). Do not translate or modify any key. Keep every `{placeholder}`
> unchanged. Set `_language_code` to "<code>" and `_language_name` to the language name written in that language.

## Noms et descriptions des services / Service names and descriptions

Ces textes viennent de Windows, pas de ces fichiers : ils s'affichent dans la langue de Windows (ou de la langue choisie si Windows la possède).
These texts come from Windows, not from these files: they follow Windows' language (or the chosen language if Windows has it).
