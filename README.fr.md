<p align="center"><img src="docs/img/banner-fr.svg" alt="Neurone, un moteur d'échecs UCI en Rust, dérivé de Stockfish" width="100%"></p>

<p align="center">
  <a href="#résultats">Résultats</a> ·
  <a href="#doù-il-vient">Origine</a> ·
  <a href="#installer">Installer</a> ·
  <a href="#compiler">Compiler</a> ·
  <a href="#limites">Limites</a> ·
  <a href="CHANGES.md">Changements</a> ·
  <a href="README.md">English</a>
</p>

**Neurone est un moteur d'échecs écrit en Rust et dérivé de [Stockfish](https://github.com/official-stockfish/Stockfish).** Sa recherche est celle de Stockfish réécrite en Rust, avec douze changements et des constantes réglées de nouveau. Son évaluation est le code C++ de Stockfish, rendu plus rapide, avec un réseau officiel de Stockfish. Il parle UCI, donc il fonctionne dans les logiciels d'échecs habituels.

À la cadence blitz du CCRL (2 min + 1 s), il a obtenu **+16 Elo [+7 ; +25]** contre Stockfish 19 sur notre ordinateur. Cela ne prouve pas qu'il est plus fort que le Stockfish d'aujourd'hui : [voir pourquoi plus bas](#résultats). Aucune liste de classement n'a encore testé Neurone.

## Résultats

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/results-fr-dark.svg">
    <img src="docs/img/results-fr-light.svg" alt="Écart Elo avec Stockfish 19 : +31 en 5 s + 0,05 s, +25 en 10 s + 0,1 s, +20 en 60 s + 0,6 s, +16 en 2 min + 1 s, +9 en 40 coups en 15 min" width="880">
  </picture>
</p>

| Cadence | Fils | Parties | Victoires / nulles / défaites | Elo [intervalle à 95 %] | Version |
|:--|:-:|--:|:-:|:--|:--|
| 5 s + 0,05 s | 1 | 1 600 | 478 / 788 / 334 | **+31** [+23 ; +39] | avant la 1.0 |
| 5 s + 0,05 s | 4 | 1 000 | 289 / 505 / 206 | **+29** [+20 ; +38] | avant la 1.0 |
| 10 s + 0,1 s | 1 | 3 200 | quatre matchs | **+25** [+20 ; +30] | quatre versions avant la 1.0 |
| 60 s + 0,6 s | 1 | 600 | 161 / 312 / 127 | **+20** [+9 ; +31] | avant la 1.0 |
| 2 min + 1 s | 1 | 610 | 152 / 334 / 124 | **+16** [+7 ; +25] | la dernière avant la 1.0 |
| 40 coups en 15 min | 1 | 300 | 71 / 166 / 63 | **+9** [−2 ; +20] | 1.0 |

> [!IMPORTANT]
> **Ces chiffres ne montrent pas que nos changements battent les progrès de Stockfish lui-même.** Neurone part de la version de développement de Stockfish du 13 décembre 2026, déjà plus forte que Stockfish 19. [Fishtest](https://tests.stockfishchess.org/) a mesuré +42,0 ± 1,3 Elo sur Stockfish 19 pour la version de développement du 20 décembre, en 60 s + 0,6 s et avec un autre livre d'ouvertures. Nous n'avons jamais mesuré Neurone contre une version de développement. Une partie de l'avance, ou toute l'avance, peut venir de Stockfish lui-même.

Trois autres choses à savoir pour lire ce tableau :

- **Rien n'est tranché en parties lentes.** À 40 coups en 15 minutes, l'intervalle contient zéro.
- **Le match en 2 min + 1 s a été nettoyé.** Sur 800 parties, nous avons retiré toutes les paires jouées quand l'ordinateur était trop occupé (22 parties avaient été perdues au temps, dont 18 par Stockfish). Avec les 800 parties, le résultat est +18 [+9 ; +27].
- **C'est un seul ordinateur et un seul livre d'ouvertures.** Intel Core i7-14700F, jusqu'à 22 parties à la fois, chaque ouverture jouée avec les deux couleurs, même taille de table pour les deux moteurs, parties arrêtées dès que le résultat était clair. Les essais indépendants sont les bienvenus.

## D'où il vient

| Partie | Origine |
|:--|:--|
| Recherche, Rust | Réécrite d'après la version de développement de Stockfish [`84eda06`](https://github.com/official-stockfish/Stockfish/commit/84eda064146c63fa3b75464ad423d6bffce4d659) |
| Évaluation, C++ | Le code de Stockfish, modifié pour aller plus vite avec les mêmes résultats |
| Réseau de neurones | `nn-f12a5c2e781c.nnue`, un réseau officiel de Stockfish ([CC0](https://github.com/official-stockfish/networks)) |
| Plateau, UCI, fils, Rust | Écrits pour Neurone |
| Douze changements de recherche | La plupart vus dans d'autres moteurs ou dans les essais de Stockfish, [chacun est crédité](CHANGES.md) |

La réécriture a été comparée à l'original : sans nos changements, avec les clés et l'ordre des coups de Stockfish, la recherche en Rust redonne la signature officielle de Stockfish, **2 447 458 nœuds**, au nœud près.

Neurone a été dirigé par [Maaattqc](https://github.com/Maaattqc). Le code et les essais ont été écrits par Claude, un modèle d'IA d'Anthropic.

## Installer

Il faut Windows 64 bits et un processeur avec AVX2 et BMI2 (Intel Haswell de 2013, AMD Zen 3 de 2020, ou plus récent).

1. Obtenir le programme : le télécharger dans les [versions publiées](../../releases) ou [le compiler](#compiler). Prendre le fichier `vnni` pour un Intel Core de 12e génération ou plus récent ou un AMD Zen 5, et le fichier `avx2` pour les autres.
2. Télécharger le réseau, 138 Mo, sur le site de Stockfish et le mettre **à côté du programme** :

   ```powershell
   Invoke-WebRequest https://tests.stockfishchess.org/api/nn/nn-f12a5c2e781c.nnue -OutFile nn-f12a5c2e781c.nnue
   ```

3. Ajouter le programme comme moteur UCI dans le logiciel d'échecs.

Le nom du fichier contient le début de son empreinte SHA-256, ce qui permet de vérifier le téléchargement : `(Get-FileHash nn-f12a5c2e781c.nnue).Hash` doit commencer par `F12A5C2E781C`.

| Option UCI | Défaut | Valeurs |
|:--|:-:|:-:|
| `Hash` (Mo) | 64 | 1 à 4096 |
| `Threads` (fils) | 1 | 1 à 64 |

## Compiler

Il faut [Rust](https://rustup.rs/) et les outils C++ de Visual Studio. Il n'y a aucune autre dépendance. Mettre le réseau dans un dossier `nets` à la racine du projet, puis :

```powershell
cargo build --release
.\target\release\neurone.exe bench 12
```

`bench` doit donner exactement ces nombres de nœuds, sur n'importe quelle machine :

| Profondeur | 12 | 14 | 15 | 16 |
|:--|--:|--:|--:|--:|
| Nœuds | 105 013 | 350 502 | 796 481 | 1 358 419 |

Pour le programme le plus rapide, il y a la compilation guidée par profil : elle compile une fois, note comment la recherche se déroule, puis compile de nouveau.

```powershell
rustup component add llvm-tools
powershell -ExecutionPolicy Bypass -File tools\pgo.ps1
```

Avec un Intel Core de 12e génération ou plus récent, ou un AMD Zen 5, ajouter `-Vnni` : sur notre i7-14700F, ce programme est environ 5 % plus rapide que la compilation simple. `cargo test --release` vérifie le générateur de coups.

## Limites

- Windows seulement pour l'instant. L'évaluation est chargée par des fonctions de Windows et compilée avec MSVC.
- Pas de MultiPV, de réflexion sur le temps adverse, de tables de finales ni de Chess960.
- Le temps gardé en réserve à chaque coup est fixé à 10 ms. Avec une connexion lente, il vaut mieux donner un peu moins de temps au moteur.
- Avec plusieurs fils, le nombre de nœuds affiché est celui du fil principal seulement.

## Contribuer

Les rapports de bogues, les résultats de matchs et les adaptations pour Linux ou macOS sont les bienvenus. Pour un changement de la recherche, ajoutez le résultat d'un match avec son intervalle de confiance. [docs/CODE.md](docs/CODE.md) décrit les fichiers (en anglais).

## Licence et remerciements

Neurone est un logiciel libre sous [licence publique générale GNU, version 3](LICENSE) ou toute version ultérieure, comme Stockfish. [CHANGES.md](CHANGES.md) donne la liste de ce qui diffère de Stockfish.

Ce moteur existe grâce au travail des [auteurs de Stockfish](cpp/stockfish/AUTHORS), des personnes qui font tourner Fishtest, du projet [Leela Chess Zero](https://lczero.org/), dont les données entraînent les réseaux, et des auteurs des moteurs nommés dans [CHANGES.md](CHANGES.md). Neurone n'est pas affilié à eux.
