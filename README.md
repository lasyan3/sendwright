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

## Enregistrement

`Ctrl+S` réécrit le fichier ouvert, variables modifiées par les scripts comprises (donc aussi les jetons qu'ils y placent).
Les champs que le prototype ne connaît pas sont conservés ; les commentaires et la mise en forme YAML ne le sont pas.
Une question est posée avant de fermer sans enregistrer, ou si le fichier a été modifié ailleurs.
Insomnia ne voit les changements qu'après une réimportation du fichier.

## Limites

- Une seule collection à la fois ; les environnements globaux ne sont pas lus.
- Les balises `{% … %}` d'Insomnia (`response`, `uuid`, `now`…), OAuth, Digest, NTLM, AWS et les certificats clients
  ne sont pas pris en charge : l'envoi échoue avec un message, sauf les certificats clients, qui sont ignorés.
- Un en-tête redéfini plus près de la requête remplace celui du parent ; Insomnia joint certaines valeurs par une virgule.
- L'affichage d'une réponse est limité à 5 Mo.

## Code

`src/model.rs` import · `src/render.rs` variables · `src/script.rs` et `assets/js/prelude.js` scripts ·
`src/save.rs` enregistrement · `src/http.rs` envoi · `src/pipeline.rs` déroulé · `src/main.rs` interface · `tests/end_to_end.rs` tests.

`assets/js/*.js` (hors `prelude.js`) sont les bibliothèques npm du même nom, regroupées avec esbuild.
