# Insomnia Lite (prototype)

Client HTTP natif en Rust et GPUI, sans Chromium, qui ouvre les collections Insomnia.

```powershell
cargo run --release -- "C:\chemin\export.yaml"
```

Sans argument, utiliser « Ouvrir… » (Ctrl+O). `Ctrl+Entrée` envoie la requête.
Dans Insomnia : exporter la collection au format **Insomnia v5** (YAML).

## Pris en charge

- Collections et dossiers, sous-environnements, cascade base → sous-environnement → dossiers.
- Variables `{{ _.nom }}` ; en-têtes et authentification hérités (Basic, Bearer, clé d'API).
- Corps texte/JSON, formulaire, multipart et fichier ; redirections ; cookies de session ; certificats du magasin Windows.
- Scripts `insomnia.*` / `pm.*` avant et après la requête (QuickJS) : environnements, `request`, `response`,
  `test`, `expect`, `sendRequest`, et `require` de chai, lodash, crypto-js, uuid, moment.

## Interface

- Les requêtes ouvertes sont des onglets, verticaux à droite ou horizontaux en haut selon les préférences ; chacun garde sa dernière réponse. Clic du milieu ou `Ctrl+W` pour fermer.
- L'application suit le réglage clair ou sombre du système : thème Clarté en clair, Veilleuse en sombre.
- Dans l'arbre, un dossier a un bandeau, un nom en gras et son nombre de requêtes.
- Les variables sont en violet (en ambre en mode sombre), ou en rouge si elles sont introuvables. Le survol affiche leur valeur et leur provenance ;
  un clic sur une variable de l'URL permet de la modifier.
- **Paramètres** : aperçu de l'URL envoyée (hors scripts et authentification) avec bouton de copie, import des paramètres
  écrits dans l'URL, modification en tableau ou en bloc (une ligne par entrée).
- **Corps** : formulaire multipart ou URL encodé, GraphQL, JSON, XML, YAML, EDN, texte, fichier ou aucun.
  Changer de type met à jour l'en-tête `Content-Type` ; une question est posée si le contenu ne peut pas être converti.
- **Auth** : clé d'API, Basic, Bearer, héritée du parent ou aucune.
- **En-têtes** : en tableau ou en bloc. **Scripts** : avant la requête et après la réponse.
- **Env.** : en JSON ou en tableau, où chaque valeur est du texte ou du JSON (nombre, liste, objet…).
- **Menu de gauche** : clic droit, ou bouton « … » au survol, pour ajouter, renommer, copier ou supprimer.
  Supprimer un dossier peut garder son contenu, déplacé au-dessus. Un double clic sur une requête la renomme.
  La racine et les dossiers ont leur authentification, dont les requêtes héritent.
  Le tri (racine) ne change que l'affichage : ordre du fichier, nom, ou dernières requêtes envoyées d'abord.
- Un point ou un nombre signale les onglets qui contiennent des données (entrées désactivées non comptées).

## Préférences

Le bouton en forme d'engrenage (`Ctrl+,`) ouvre les préférences, enregistrées à chaque changement dans
`%APPDATA%\insomnia-lite\preferences.json` (`~/.config/insomnia-lite/preferences.json` hors Windows) :

- `tabs` : `"vertical"` (par défaut) ou `"horizontal"`, disposition des requêtes ouvertes.
- `response` : `"below"` (par défaut) ou `"beside"`, réponse sous la requête ou à sa droite.
- `environment` : `"json"` (par défaut) ou `"table"`, affichage de l'environnement.
- `collections` : pour chaque fichier ouvert, le tri choisi et la date du dernier envoi de chaque requête.

## Enregistrement

`Ctrl+S` réécrit le fichier ouvert, variables modifiées par les scripts comprises (donc aussi les jetons qu'ils y placent).
Les champs que le prototype ne connaît pas sont conservés ; les commentaires et la mise en forme YAML ne le sont pas.
Une question est posée avant de fermer sans enregistrer, ou si le fichier a été modifié ailleurs.
Insomnia ne voit les changements qu'après une réimportation du fichier.

## Limites

- Les requêtes et les dossiers ne peuvent pas être déplacés ; seules les requêtes peuvent être copiées.
- Une seule collection à la fois ; les environnements globaux ne sont pas lus.
- Les balises `{% … %}` d'Insomnia (`response`, `uuid`, `now`…), OAuth, Digest, NTLM, AWS et les certificats clients
  ne sont pas pris en charge : l'envoi échoue avec un message, sauf les certificats clients, qui sont ignorés.
- Un en-tête redéfini plus près de la requête remplace celui du parent ; Insomnia joint certaines valeurs par une virgule.
- L'affichage d'une réponse est limité à 5 Mo.

## Code

`src/model.rs` import · `src/render.rs` variables · `src/script.rs` et `assets/js/prelude.js` scripts ·
`src/save.rs` enregistrement · `src/prefs.rs` préférences · `src/tree.rs` arborescence et tri · `src/edit.rs` types de corps, authentification et import d'URL · `src/http.rs` envoi · `src/pipeline.rs` déroulé · `src/vars.rs` valeur des variables affichées ·
`src/main.rs` interface · `src/sidebar.rs` menu de gauche · `src/table.rs` tableau nom / valeur · `src/input.rs` champs à variables · `src/look.rs` pastilles, icônes et indicateurs · `src/theme.rs` et `assets/theme.json` thème et panneaux · `tests/end_to_end.rs` tests.

`assets/icon/icon.svg` est l'icône d'origine ; `icon.ico` en est tiré (16 à 256 px) et `build.rs` l'intègre à l'exécutable.

`assets/js/*.js` (hors `prelude.js`) sont les bibliothèques npm du même nom, regroupées avec esbuild.
