# Sendwright (prototype)

> Independent project, not affiliated with, endorsed by or sponsored by Kong Inc.
> "Insomnia" is a trademark of Kong Inc., mentioned here only to describe compatibility.

Client HTTP natif en Rust et GPUI, sans Chromium, qui ouvre les collections Insomnia.

```powershell
cargo run --release -- "C:\chemin\export.yaml"
```

Le fichier s'ajoute aux collections déjà ouvertes ; on peut aussi utiliser « Ouvrir… » (Ctrl+O) ou « Nouvelle collection ». `Ctrl+Entrée` envoie la requête.
Dans Insomnia : exporter la collection au format **Insomnia v5** (YAML).

## Pris en charge

- Collections et dossiers, sous-environnements, cascade base → sous-environnement → dossiers.
- Variables `{{ _.nom }}` ; en-têtes et authentification hérités (Basic, Bearer, clé d'API).
- Corps texte/JSON, formulaire, multipart et fichier ; redirections ; cookies de session ; certificats du magasin Windows.
- Scripts `insomnia.*` / `pm.*` avant et après la requête (QuickJS) : environnements, `request`, `response`,
  `test`, `expect`, `sendRequest`, et `require` de chai, lodash, crypto-js, uuid, moment.

## Interface

- **Personal Workspace** : la racine de l'arbre contient toutes les collections, rouvertes au démarrage. Clic droit sur une collection pour ses
  environnements, son authentification, la renommer, afficher son fichier ou la retirer (avec ou sans suppression du fichier).
  Une collection créée dans l'application est un fichier de `%APPDATA%\sendwright\collections`.
- **Environnements** : le bouton à côté de la liste permet d'ajouter, renommer, copier, supprimer et activer les sous-environnements de la
  collection affichée. Chaque collection retient son environnement actif.
- **Historique** (sous la réponse) : les 20 derniers envois de chaque requête, avec réponse, console et tests ; un clic les réaffiche.
- Les requêtes ouvertes sont des onglets, verticaux à droite ou horizontaux en haut selon les préférences ; chacun garde sa dernière réponse. Clic du milieu ou `Ctrl+W` pour fermer,
  double clic pour renommer. Ils sont rouverts au démarrage, sauf les requêtes non enregistrées.
- Les onglets sont regroupés par collection, sous son nom. Une pastille de la même teinte accompagne ce nom
  et la collection dans l'arbre.
- **Requête non enregistrée** : `Ctrl+N`, ou le bouton « + » des onglets, ouvre une requête en italique, qui s'envoie sans être ajoutée au
  fichier. Elle utilise l'environnement, les en-têtes et l'authentification de la collection affichée. « Enregistrer dans » choisit sa collection et son dossier ;
  `Ctrl+S` la met à la racine de sa collection. Elle n'a pas d'historique, et une question est posée avant de la perdre.
- Plusieurs requêtes peuvent être envoyées en même temps ; un indicateur tourne sur leur onglet. Fermer l'onglet n'interrompt pas l'envoi :
  sa réponse va dans l'historique. Pendant un envoi, sa requête ne peut pas être supprimée, ni sa collection retirée ou rechargée,
  et les environnements de celle-ci ne peuvent pas être ajoutés ou supprimés.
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
  Les collections et les dossiers ont leur authentification, dont les requêtes héritent.
  Le tri se règle dans le menu de « Personal Workspace » et vaut pour toutes les collections, elles-mêmes comprises. Il ne change que
  l'affichage : ordre du fichier, nom, ou dernières requêtes envoyées d'abord. L'arbre se déplie et défile jusqu'à la requête affichée.
- Un point ou un nombre signale les onglets qui contiennent des données (entrées désactivées non comptées).

## Préférences

Le bouton en forme d'engrenage (`Ctrl+,`) ouvre les préférences, enregistrées à chaque changement dans
`%APPDATA%\sendwright\preferences.json` (`~/.config/sendwright/preferences.json` hors Windows) :

- `tabs` : `"vertical"` (par défaut) ou `"horizontal"`, disposition des requêtes ouvertes.
- `response` : `"below"` (par défaut) ou `"beside"`, réponse sous la requête ou à sa droite.
- `environment` : `"json"` (par défaut) ou `"table"`, affichage de l'environnement.
- `workspace` : fichiers des collections, dans leur ordre d'ajout.
- `opened` : requêtes ouvertes, dans l'ordre des onglets ; `shown` désigne celle affichée.
- `sort` : tri de l'arborescence (`"manual"` par défaut, `"name-asc"`, `"name-desc"` ou `"recent"`).
- `collections` : pour chaque fichier, l'environnement actif, l'état replié et la date du dernier envoi de chaque requête.

## Enregistrement

Chaque modification est enregistrée dans le fichier de sa collection une demi-seconde après la dernière saisie, variables modifiées
par les scripts comprises (donc aussi les jetons qu'ils y placent). L'état s'affiche sous l'arbre ; `Ctrl+S` enregistre aussitôt.
Les champs que le prototype ne connaît pas sont conservés ; les commentaires et la mise en forme YAML ne le sont pas.
Une question est posée si le fichier a été modifié ailleurs, ou en quittant si quelque chose n'a pas pu être enregistré
(par exemple un environnement au JSON invalide).
Insomnia ne voit les changements qu'après une réimportation du fichier.

L'historique est dans `%APPDATA%\sendwright\history`, en clair : il peut contenir des jetons ou des données reçues. Seuls les 5 premiers Mo
d'une réponse sont conservés. Supprimer une requête, ou le fichier d'une collection, efface son historique.

## Limites

- Les requêtes et les dossiers ne peuvent pas être déplacés ; seules les requêtes peuvent être copiées.
- Les environnements globaux ne sont pas lus. Un envoi en cours ne peut pas être annulé.
- L'historique ne garde pas le corps ni les en-têtes envoyés.
- Les balises `{% … %}` d'Insomnia (`response`, `uuid`, `now`…), OAuth, Digest, NTLM, AWS et les certificats clients
  ne sont pas pris en charge : l'envoi échoue avec un message, sauf les certificats clients, qui sont ignorés.
- Un en-tête redéfini plus près de la requête remplace celui du parent ; Insomnia joint certaines valeurs par une virgule.
- L'affichage d'une réponse est limité à 5 Mo.

## Code

`src/model.rs` import · `src/render.rs` variables · `src/script.rs` et `assets/js/prelude.js` scripts ·
`src/save.rs` enregistrement · `src/history.rs` historique · `src/prefs.rs` préférences · `src/tree.rs` arborescence et tri · `src/edit.rs` types de corps, authentification et import d'URL · `src/http.rs` envoi · `src/pipeline.rs` déroulé · `src/vars.rs` valeur des variables affichées ·
`src/main.rs` interface · `src/workspace.rs` collections et enregistrement automatique · `src/environments.rs` environnements · `src/runs.rs` envoi et historique · `src/drafts.rs` requêtes non enregistrées · `src/sidebar.rs` menu de gauche · `src/table.rs` tableau nom / valeur · `src/input.rs` champs à variables · `src/look.rs` pastilles, icônes et indicateurs · `src/theme.rs` et `assets/theme.json` thème et panneaux · `tests/end_to_end.rs` tests.

`assets/icon/icon.svg` est l'icône d'origine ; `icon.ico` en est tiré (16 à 256 px) et `build.rs` l'intègre à l'exécutable.

`assets/js/*.js` (hors `prelude.js`) sont les bibliothèques npm du même nom, regroupées avec esbuild.

## License

[Apache-2.0](LICENSE). See [NOTICE](NOTICE) for credits and [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt) for the
licenses of the bundled libraries. Ship these three files with any binary.
After changing dependencies, run `node tools/third-party-licenses.mjs`.

Si `%APPDATA%\insomnia-lite` (ancien nom de l'application) existe et pas `%APPDATA%\sendwright`, il reste utilisé.
