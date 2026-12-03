# Universal Vault — Addendum: Encoding Profiles, Domains, Plugins und Routing

**Datum:** 03.12.2026  
**Adressat:** Codex / Implementierungsagent  
**Basis:** `docs/VAULT_ARCHITECTURE.md`, Steam Vault Sync  
**Status:** Architekturentscheidungen aus der fortgesetzten Konzeptdiskussion; binäres Format und konkrete Implementierung sind zu validieren.

## 0. Auftrag und aktueller Implementierungsstand

Dieses Addendum ergänzt die ursprüngliche Spezifikation und hat bei Widersprüchen hinsichtlich Encoding, Deduplizierung, Plugin-Persistenz und Routing Vorrang. Alle übrigen Anforderungen, insbesondere sichere lokale Arbeitskopien, Workspace-/Projektverwaltung, Snapshots, passive NAS-Kompatibilität und Datenintegrität, bleiben bestehen. Die bereits im Checkout aktualisierte Hauptspezifikation nicht durch die ältere Gesprächsversion ersetzen. Dieses Dokument als `docs/VAULT_ENCODING_ADDENDUM.md` aufnehmen und die betroffenen Passagen und ADRs der aktuellen Hauptspezifikation mit einem Verweis harmonisieren.

Laut dem vom Nutzer übermittelten Codex-Bericht ist der erste isolierte P0-Meilenstein implementiert:

- Rust CLI initialisiert ein separates Vault, archiviert mehrere Pfade als unveränderliche Revision, verifiziert Chunks und restauriert beliebige Revisionen in ein frisches Verzeichnis.
- BLAKE3-adressierte Chunks werden derzeit projekt- und revisionsübergreifend dedupliziert; Zstandard mit RAW-Fallback ist vorhanden. Steam bleibt außerhalb des Storage Core.
- Bestehende Vault-Daten wurden laut Bericht nicht migriert, verändert oder gelöscht.
- Frontend-Build, drei isolierte Legacy-VDF-Tests, sieben neue Integrationstests, Clippy und CLI-Roundtrip bestanden laut Bericht. Vollständiger Tauri-Testbuild scheiterte an fehlenden Linux-Desktop-Bibliotheken.
- Windows/SMB, Power-Loss-Durability, konfliktbewusste Hydration und Eviction sind offen. Nächster geplanter Schritt: persistente Workspace-Ownership und Qualifikation des Filesystem-Backends vor destruktiven Operationen.

Referenzen im Checkout: `crates/vault-core/src/lib.rs`, `docs/repository-assessment.md`, `docs/VAULT_ARCHITECTURE.md`. Diese Dateien und Tests zuerst tatsächlich lesen; ob Packfiles bereits implementiert sind, welche Layouts, Commit-Semantiken und Parameter existieren, ist nicht aus dem Bericht ableitbar. Der Bericht ist keine unabhängige Validierung.

**Auftrag:** Vor weiteren Formatfestlegungen die neuen Abstraktionen in den bestehenden Core integrieren, möglichst klein und rückwärtsverträglich. Den geplanten Ownership-/Backend-Meilenstein fortsetzen; keine vorzeitige Implementierung eines dynamischen Plugin-Loaders, komplexen Routing-Optimierers oder destruktiver Migration. Den bestehenden validierten Roundtrip als Regressionstest erhalten. Neue Test-Vaults ausschließlich in isolierten temporären Verzeichnissen erzeugen.

## 1. Kernentscheidung: strikte Encoding Profiles statt globaler physischer Deduplizierung

Die bisherige Regel „identische Originaldaten vaultweit einmal speichern, unabhängig vom Encoder“ wird ersetzt. Der Grund: Bei einem gemeinsamen Index für ZSTD Level 1 und Level 9 hängt die tatsächlich gespeicherte Repräsentation davon ab, welches Projekt den Chunk zuerst geschrieben hat. Die ausgewählte Kompressionsstrategie verliert damit ihre Verbindlichkeit. Bei verschiedenen Codecs entstehen zusätzlich unbeabsichtigte Decoder-Abhängigkeiten.

Wir unterscheiden:

| Entität | Bedeutung |
|---|---|
| Logical Chunk | Identität der originalen Bytefolge: BLAKE3 über unkomprimierte, untransformierte Daten |
| Codec Bundle | Versionierte Implementierungen/Referenzdecoder eines Codec-Formats, ggf. Encoder, Lizenz und Plattformartefakte |
| Encoding Profile | Unveränderliche Definition einer vollständigen zulässigen Encoding-Pipeline und ihrer persistenzrelevanten Parameter |
| Encoding Domain | Physischer Deduplizierungsbereich genau eines Encoding Profiles innerhalb eines Vaults |
| Physical Chunk | Kodierte Repräsentation eines Logical Chunk innerhalb einer Domain |
| Chunking Profile | Separat definierte Strategie zur Aufteilung der ursprünglichen Dateien in Chunks |
| Routing Policy | Workspace-/Projektregel für die explizite Wiederverwendung anderer Domains |
| Packfile | Unveränderlicher Container unabhängig dekodierbarer Chunks genau einer Domain |

```
LogicalChunkID = BLAKE3(original_bytes)
PhysicalChunkKey = (EncodingProfileID, LogicalChunkID)
```

Innerhalb desselben Vaults entspricht eine Domain genau einer unveränderlichen Profile-ID. Falls separate Sicherheits-/Mandantendomänen später nötig werden, muss die Repository-Identität entsprechend erweitert werden; Routing ist keine Zugriffskontrollgrenze. Gleiche Originaldaten in zwei Domains können physisch doppelt vorliegen. Innerhalb einer Domain deduplizieren alle Projekte, Workspaces und Revisionen weiterhin gemeinsam.

Die Kompressionslevel dürfen nicht mit einer garantierten Dekompressionsgeschwindigkeit gleichgesetzt werden: ZSTD-Level beeinflussen insbesondere die Kompressionsdauer, Decode-Zeit und Größe hängen auch von Daten, Encoder-Version und Hardware ab. Strikte Profile sichern die gewählte Encoding-Policy und vermeiden zufällige Übernahme fremder Profile, garantieren jedoch weder bitidentische Ausgabe jedes Encoders noch feste Laufzeiten.

## 2. Profile, Versionsidentität und Konfiguration

Profilwahl nur auf Workspace- und Projektebene. Workspace liefert Default, Projekt kann erben oder explizit überschreiben. Keine Benutzerauswahl pro Datei, Chunk oder Snapshot. Neue Projektversionen und historische Snapshots bleiben über ihre tatsächlichen Referenzen lesbar. Keine rückwirkende Interpretation alter Referenzen anhand aktueller Einstellungen.

Profile sind unveränderlich, sobald gespeichert. Eine Änderung persistenzrelevanter Parameter erzeugt ein neues Profil, keine Mutation der alten Definition. Displayname/Label ist kein Teil der Identität. Eine kanonisch serialisierte, versionierte Profildefinition mit stabiler ID (z. B. BLAKE3 dieser Definition mit Domain-Separation) ist bevorzugt; Serialisierungsformat, Default-Normalisierung, Integer-/Enum-Kodierung und Testvektoren vor Festschreibung spezifizieren. IDs nie aus frei änderbaren Namen ableiten.

Beispiel (konzeptionell, nicht verbindliches TOML-Format):

```toml
[encoding_profiles.zstd_fast]
codec = "zstd"
codec_format = "zstd-frame-v1" # interne Kennung für spezifizierte kompatible Frames
encoder_policy_version = 1
level = 1
transform = "none"
raw_fallback = true
minimum_savings_percent = 2

[encoding_profiles.zstd_archive]
codec = "zstd"
codec_format = "zstd-frame-v1"
encoder_policy_version = 1
level = 9
transform = "none"
raw_fallback = true
minimum_savings_percent = 2

[workspace.games.encoding]
primary_profile = "zstd_fast"

[project.cyberpunk.encoding]
primary_profile = "zstd_archive"
```

Neue Domain bei Wechsel von Codec, Level, relevanter Encoder-Strategie/Window-Parametern, Dictionary-Inhalt, Transformationspipeline, inkompatibler Format-/Policy-Version oder RAW-Fallback-Richtlinie. Dictionary-ID muss auf unveränderliche verifizierbare Daten verweisen, die im Vault verfügbar sind. Encoder-Upgrades auf Auswirkungen prüfen; konservativ neue Profil-/Policy-Version, wenn die zugesicherten Eigenschaften nicht gleichwertig sind. Native CPU/GPU-Implementierung darf dasselbe Profil bedienen, wenn Format und Profilvertrag eingehalten werden. Threadzahl (reines Scheduling), I/O-Limits und Packfile-Zielgröße gehören nicht in die Profilidentität. Chunkgröße/Chunker sind eine getrennte Abstraktion; sie beeinflussen die resultierenden Original-Hashes, nicht zwingend die Encoding Domain.

RAW-Fallback ist ausdrücklich Bestandteil eines Profils, keine fremde Domain. Unkomprimierbare Daten werden bei erlaubtem Fallback original gespeichert. Der tatsächliche Chunk-Flag entscheidet, ob Decoder/Inverse-Transform benötigt werden. Die Auswahl muss deterministisch nach definierter Policy erfolgen, nicht zufällig je nach verfügbarer Hardware. Bei RAW nur dann ohne Transformation speichern, wenn der Decodervertrag dies eindeutig beschreibt.

## 3. Packfiles und kompakte Metadaten

Original-Chunks fester Zielgröße (letzter Chunk ggf. kürzer) oder Content-Defined Chunking. Unabhängige Kompression erzeugt variable Encoded-Chunk-Längen. Ein Packfile enthält mehrere dieser Repräsentationen, bis eine konfigurierte Zielgröße erreicht wird. Niemals das gesamte Pack als einen einzigen Kompressionsstream speichern.

**Invariante:** genau eine Encoding Domain pro Packfile, auch bei späterem Routing. Gemeinsame Parameter einmal als Profile-ID im Header und unveränderliche Definition im Repository; keine Wiederholung von Level, Codec, Dictionary und gemeinsamen Transformationsparametern in jedem Chunk. Individuelle Parameter nur wenn das Profil sie ausdrücklich erfordert und das Format sie versioniert abbildet. RAW-Flag bleibt pro Chunk nötig.

Konzeptionelles Layout:

```
Pack header: magic, format version, pack ID, profile ID, layout information
Repeated records: original hash, original length, encoded length, flags,
                  optional checksum, encoded payload
Footer/index: range offsets, record count, integrity metadata
```

Index domainlokal nach Original-Hash; Position = Pack-ID + Offset + Encoded Length, Original Length und Flags. Index aus Packs und den benötigten Profildefinitionen rekonstruierbar; keine lokale SQLite als einzige Metadatenquelle. Pack-/Profil-Header, Footer und Index müssen widerspruchsfrei geprüft werden. Kanonische Byteordnung, Grenzen, Überlaufprüfungen, Prüfsummen, Versionskompatibilität und Recovery dokumentieren. Unbekannte IDs/Flags/Versionen fail closed; Decoder-Ausgabe auf erwartete Länge begrenzen und Hash prüfen. Keine persistente Rust-Struct-Dump-Serialisierung mit plattformabhängigem Padding.

Die zuvor diskutierten 68 vs. 53 Byte pro Chunk sind nur illustrative Feldsummen, kein verbindlicher Layoutvertrag. Bei 10 TiB eindeutigen Daten und 8 MiB Chunks spart eine Reduktion um 15 Byte rund 18,75 MiB. Der größere Nutzen liegt in homogenen Packs, kleineren Indizes, klarer Decoder-Zuordnung, Recovery und Wartbarkeit. Redundante Metadaten nur nach Messung/Recovery-Tests entfernen. Zielgrößen 8–16 MiB Chunks und 256 MiB–1 GiB Packs bleiben Benchmark-Kandidaten, nicht fest verdrahtete Anforderungen.

Schreibpfad: Originaldaten → Chunking → Original-Hash → Lookup in primärer Domain (später zugelassene Fremddomains) → bei Miss Transform/Encode → immutable Pack → Index → validierter Commit. Treffer sparen Encoding und Nutzdatentransfer. Restore: tatsächliche Domain + Original-Hash → Index → Pack-Range-Read → Decode/Inverse-Transform → Längen-/BLAKE3-Prüfung → native Arbeitskopie. Clientseitige Verarbeitung bleibt Pflicht für passive NAS-Unterstützung.

## 4. Plugin-Architektur und KI-spezifische Kompression

Zwei grundsätzlich verschiedene Kategorien:

- Runtime Plugins: Steam/Launcher, Projekt-Discovery, Format-Analyzer, Chunker, Policy-/Prefetch-Hooks, Encoder-Selektoren und kompatible Hardwarebeschleunigung. Ihre Deinstallation darf keine gespeicherten Daten unlesbar machen.
- Storage Format Extensions: neue persistente Codecs und reversible Transformationen, ggf. Decoder-relevante Dictionaries und Parameter. Strenge Versionierung, Portabilität, Verfügbarkeit und Deinstallationsschutz notwendig.

Erweiterungspunkte: Application, Format Analyzer, Chunker, Transform, Codec, Compute Backend, Storage Backend, Filesystem Adapter, Policy. Core besitzt ausschließlich die Autorität über Transaktionen, Referenzen, Snapshots, Konflikte, Garbage Collection und Löschentscheidungen. Plugins liefern Daten/Capabilities und Vorschläge, keine direkten unkontrollierten Änderungen an Core-Metadaten.

Eine Processing Pipeline kann aus einer reversiblen Transformation und einem Codec bestehen. BLAKE3 wird immer vor beiden berechnet. Inverse Transformation muss exakt reproduzierbar sein. Standard-Codecs zunächst integriertes ZSTD + RAW (bereits gemeldet), LZ4 ergänzen; Byte Shuffle/Bitshuffle als Kandidaten für spätere standardisierte Profile. AI-Plugin kann Safetensors/GGUF erkennen und BF16/FP32-geeignete Profile empfehlen, aber nicht eigenständig auf einen fremden Codec pro Datei/Chunk umschalten. Falls eine spezialisierte Pipeline formatabhängig intern unterschiedliche Pfade nutzt, muss der gesamte Algorithmus einschließlich Selektionsregeln und benötigter Decoder Teil desselben versionierten Profils sein; keine implizite Überschreitung der erlaubten Pipeline. Das Nutzerprofil bleibt auf Projekt-/Workspace-Ebene. Zunächst kein adaptives per-Chunk-Mischen beliebiger Codecs.

Motivation: Bei KI-Gewichten kann verlustfreie Byte-/Bit-Umsortierung oder ein Spezialcodec wie ZipNN die Kompression gegenüber gewöhnlichem ZSTD verbessern. Quantisierte oder bereits komprimierte Modelle können dagegen kaum zusätzlichen Gewinn bieten. Keine Quantisierung oder verlustbehaftete Transformation. Quellen als Evaluierungskandidaten: https://github.com/zipnn/zipnn , https://arxiv.org/abs/2411.05239 , https://github.com/Blosc/c-blosc2 . Ergebnisse auf eigenen unabhängigen Chunks, Datenformaten, Größen und Hardware messen; keine publizierten Gesamtdatensatzwerte als garantierte Leistung übernehmen. GPU-Codecs erst nach CPU-/I/O-Messung, identische portable Formatsemantik vorausgesetzt.

## 5. Codec Bundles und langfristige Wiederherstellbarkeit

Encoder/Decoder nicht pro Chunk und nicht pro Profil mehrfach ablegen. Ein Codec Bundle kann viele Profile bedienen, z. B. ZSTD 1/3/9. Repository enthält versionierte Definitionen, erforderliche Decoder-/Transform-IDs und ggf. archivierte Bundle-Artefakte mit Manifest, Prüfsummen, Lizenz, Zielplattform/ABI und optional Quellcode oder portablem Referenzdecoder.

```
vault/
  repository metadata
  codecs/<bundle-id>/manifest + optional artifacts
  profiles/<profile-id>/definition
  domains/<profile-id>/packs + indexes
  workspaces/...
  manifests/...
  refs/...
```

Nur logische Zielstruktur, mit dem tatsächlich implementierten Layout abgleichen. Standardcodecs können integriert bleiben; ein Bundle muss nicht zwingend native Binärdateien duplizieren, solange erforderliches Format eindeutig spezifiziert und dauerhaft wiederherstellbar ist. Für externe persistenzrelevante Erweiterungen soll das benötigte Bundle einmal im Vault archiviert werden, soweit Lizenz und Plattform dies erlauben. Decoder hat Vorrang vor Encoder. Native DLL/SO sind nicht plattformübergreifend; WASM/Referenzdecoder oder archivierter Quellcode sind Optionen, noch keine ausgewählte ABI. Archivierter Quellcode allein garantiert keinen reproduzierbaren Build. Signaturen, vertrauenswürdige Herausgeber, explizite Autorisierung und sichere Ausführung prüfen; niemals ausführbaren Code ungeprüft vom NAS laden. Fehlender Decoder muss vor Restore erkannt werden, nicht erst nach Überschreiben lokaler Dateien. Für P0 keine externen persistenzrelevanten Plugins ausführen.

Deinstallation eines lokalen Bundles kann bei weiter vorhandener Vault-Abhängigkeit die Fähigkeiten dieses Clients einschränken; vollständige Entfernung aus dem Repository erst nach Migration aller erreichbaren Referenzen (aktuelle Revisionen, erhaltene Snapshots, ggf. Recovery-/Staging-Referenzen und aktive Leser) und Integritätsprüfung. Keine automatische Entfernung benötigter Dictionaries oder inverser Transformationen.

## 6. Routing: ausschließlich Workspace-/Projekt-Policy

**Verbindliche Korrektur des früheren Domain-zu-Domain-Vorschlags:** Encoding Domains enthalten keine Routing Policy, kennen keine Workspaces und entscheiden nicht über Fremdreferenzen. Ein Workspace liefert Standard-Routing-Regeln, ein Projekt kann sie vollständig überschreiben, einschließlich expliziter Isolation. Globale erlaubte Codecs/Profiles im Vault bleiben eine übergeordnete Kompatibilitätsgrenze.

Primärprofil bestimmt immer das Ziel für neue Chunks. Routing erlaubt lediglich die Wiederverwendung bereits vorhandener physischer Chunks in ausdrücklich zugelassenen anderen Domains. Standard: aus. Keine implizite Transitivität. A darf Domain B verwenden und ein anderes Projekt in B darf C verwenden → A darf C nicht automatisch verwenden. Bidirektionales Verhalten entsteht durch zwei explizite Policies, nicht durch automatische Rückfreigabe. Policies sind keine Sicherheitsgrenze für den Zugriff auf Inhalte; Mandantentrennung ist separat zu entwerfen.

Beispiel:

```toml
[workspace.games.encoding]
primary_profile = "zstd_fast"
allowed_domains = []

[project.cyberpunk.encoding]
primary_profile = "zstd_fast"
allowed_domains = ["zstd_archive"]

[workspace.development.encoding]
primary_profile = "zstd_archive"
allowed_domains = ["zstd_fast"]

[project.vault_engine.encoding]
primary_profile = "zstd_archive"
allowed_domains = [] # explicit override, not inheritance
```

Projekt mit nicht gesetzter Routing-Konfiguration erbt Workspace-Policy; explizit leere Liste bedeutet Strict Mode. Referenzen intern über unveränderliche IDs, nicht die hier lesbaren Namen. Ziele zunächst Encoding Domains, nicht Zielprojekte oder Zielworkspaces: Letzteres würde zusätzliche Prüfung der tatsächlichen Projektmitgliedschaft und ggf. Rechte erfordern. Kein Nutzen für den ersten Prototyp. Die Quelle der Policy ist dennoch ausschließlich Workspace/Projekt.

Deterministischer Suchablauf (spätere Implementierung): primäre Domain zuerst; bei Miss explizit erlaubte Domains in konfigurierter stabiler Reihenfolge; bei Miss Encode ausschließlich im Primärprofil. Bei mehreren Treffern zunächst keine dynamische Optimierung. Keine Verfolgung der Routing-Regeln anderer Projekte, keine Ketten aus Alias-Referenzen. Ein Manifest referenziert immer die konkrete tatsächliche physische Domain direkt.

Spätere optionale Bedingungen: vorhandene Decoder-Kompatibilität, Prioritäten, Mindestgröße/-ersparnis, erwartete Decode-Kosten. Performance ist Schätzung, keine Garantie. Ein Workspace/Projekt darf bei Routing gemischte Profile referenzieren; dies ist eine bewusst akzeptierte Abweichung von Strict Mode. UI/CLI zeigen primäres Profil, tatsächliche Fremddomains, benötigte Decoder und belegte/geschätzte Bytes. Kein stiller Fallback auf unzulässige Domains.

## 7. Manifeste, historische Referenzen und Policy-Änderungen

Manifeste müssen unabhängig von veränderlicher Policy auflösbar sein. Empfehlung: Default-Domain-ID und optional eine kompakte Domain-Tabelle im Manifest (oder in einer versionierten immutable Storage-Mapping-Struktur); jede Chunk-Referenz enthält Hash und Domain-Index, bei rein striktem Format kann Index implizit sein. Keine per-Chunk-Kopie aller Encoderparameter. Eine Domain-Tabelle mit 1-Byte-Index ist nur eine Layoutoption; Grenzen und Erweiterbarkeit spezifizieren. Die physischen Packfiles bleiben homogen.

```
Manifest / storage mapping
  default_domain: profile-A
  domain_table: [profile-A, profile-B]
  files:
    path -> [(hash1, 0), (hash2, 1), (hash3, 0)]
```

Bereits in P0 eine eindeutige feste Domain-Zuordnung pro archiviertem Stand vorsehen; späteres Routing darf kein unlesbares Altformat erzeugen. Das frühere Modell, Snapshots ausschließlich über die aktuell konfigurierte Projekt-Domain aufzulösen, wird bewusst präzisiert: aktuelle Einstellungen allein sind keine gültige historische Referenz. Migration erzeugt neue verifizierte Storage-Mappings oder Manifeste und schaltet diese atomar um. Historischer Inhalt, Zeitstempel, Name, Schutzstatus und logische Revisionsidentität bleiben erhalten. Falls die bestehende Revision-ID content-addressed aus dem gesamten Manifest gebildet wird, darf dieses Manifest nicht unter derselben ID umgeschrieben werden. Trennung logischer Snapshot-ID und physischer Manifest-ID evaluieren; ggf. explizite Migrationstabelle und atomare Generation. Keine angeblich unveränderlichen Objekte in-place editieren.

Routing-Änderungen:

- Aktivieren/weitere Domain erlauben: keine rückwirkende Migration; wirkt auf neu aufgelöste Referenzen.
- Soft Disconnect: keine neuen Fremdreferenzen in entfernte Domains. Bestehende Revisionen behalten ihre tatsächlichen Referenzen; beim Erstellen neuer Revisionen auch übernommene unveränderte Referenzen prüfen und nicht verbotene Fremdreferenzen stillschweigend neu veröffentlichen. Wenn nötig gezielt in zulässige Domain migrieren. Historische Abhängigkeit klar anzeigen.
- Hard Disconnect: alle betroffenen aktuellen und erhaltenen historischen Fremdreferenzen in die primäre Domain (oder explizit verbleibende zulässige Zielprofile) migrieren; bei vollständiger Isolation ausschließlich primäre Domain. Erst nach Commit und Verifikation als isoliert kennzeichnen.
- Profilwechsel: bestehendes Projekt einschließlich aller erhaltenen Snapshots explizit migrieren, standardmäßig keine historische Profilmischung durch bloße Änderung eines Settings. Workspace-Wechsel gilt nur für erbende Projekte; Planung pro betroffenem Projekt. Keine Policy-Änderung als erfolgreiche Migration ausgeben.

GC, Verify, Restore, Decoder-Uninstall und Migration verwenden die tatsächlichen Referenzen über alle Domains. Keine GC nur auf Basis primärer Projektzuordnungen. Fremdreferenzen und laufende Reader/Writer müssen gepinnt sein. Snapshot löschen heißt Referenz entfernen, nicht direkt Packs löschen. In P0 weiterhin keine automatische destruktive GC.

## 8. Streaming-Migration und Rechunking

### Recompression / Wechsel von Encoding Profile oder Decoder

Keine vollständige lokale Rekonstruktion notwendig. Für alle betroffenen Projekte und erhaltenen Snapshots Menge eindeutiger (Original-Hash, Quelle, Zielprofil) bestimmen; vorhandene gültige Ziel-Chunks wiederverwenden. Fehlende Ziel-Chunks per Range Read laden, dekodieren, Original-Hash/Länge prüfen, mit Zielprofil encodieren, in neue homogene Packs schreiben, Ziel-Repräsentation verifizieren. Jeder eindeutige Hash muss pro Zieldomain höchstens einmal neu encodiert werden (abgesehen von Retries). Original-Hashes bleiben gleich. Andere Projekte dürfen ihre alten Repräsentationen weiterhin benutzen.

### Rechunking / Änderung von Chunkgröße oder Chunker

Codec-interne Blockparameter sind nicht mit Original-Chunkgrenzen zu verwechseln. Reine Änderung persistenter Encoding-Parameter → Recompression. Änderung der ursprünglichen Chunkgrenzen → Rechunking: geordnete ursprüngliche Bytefolge pro Datei streamen, neue Grenzen und Hashes berechnen, Ziel-Chunks deduplizieren und encodieren, neue versionierte Dateimanifeste/Storage-Mappings erzeugen. Alte und neue Chunk-Hashes können teilweise gleich sein, im Allgemeinen ändern sie sich. Identische historische Dateiversionen können wiederverwendet werden. Keine volle temporäre Kopie auf lokaler SSD notwendig. File-Hash/Bytefolge und historische Dateimetadaten müssen unverändert bleiben. Neue Chunking-Profile für Bestandsprojekte nur über explizite Migration; P2.

### Sicherheitsanforderungen an beide Migrationen

1. Dry-run: Umfang, betroffene Projekte/Snapshots, benötigte Decoder, Zielprofil, eindeutige Bytes und konservativer Peak-Speicherbedarf inklusive alter und neuer Packs, Index und Journal. Unbekannte Parameter nicht als exakte ETA angeben.
2. Exklusive Writer-Koordination, Revision-/Generation-Pins, persistentes resumierbares Journal; alte Daten weiterhin verfügbar. Keine Migration parallel zu unqualifiziertem Multi-Writer oder GC.
3. Ziel-Chunks/Manifeste vollständig veröffentlichen und verifizieren, erst danach Commit der neuen Referenzen. Lokale Arbeitskopien nicht anfassen. Commit-Grenzen bei mehreren Projekten explizit dokumentieren (pro Projekt vs. gesamte Migration); ein teilweiser Erfolg darf kein altes Bundle vorzeitig freigeben.
4. Recovery muss nach jedem Abbruch einen gültigen lesbaren alten oder neuen Stand liefern. Niemals alte Packs löschen, solange sie von irgendeiner retained Revision, Recovery-Operation oder aktivem Leser benötigt werden.
5. Erst nach erfolgreicher Referenzprüfung und später qualifizierter GC alte Repräsentationen entfernen. Profil-/Codec-Deinstallation verweigern, falls Restabhängigkeiten existieren.

Beispiel: 100 Snapshots zu je 100 GB, aber insgesamt nur 140 GB eindeutige Original-Chunks. Recompression verarbeitet höchstens diese eindeutigen Chunks pro Zielprofil statt 10 TB logisch referenzierter Daten; zusätzliche Metadatenarbeit, Wiederholungen und I/O sind separat zu berücksichtigen.

## 9. Abwägungen

| Alternative | Entscheidung und Konsequenz |
|---|---|
| Globaler Hash-Index über alle Profile | Verworfen als Default: Speicherhistorie entscheidet über Encoding und unerwartete Decoder. |
| Nur nach Codec/Decoder deduplizieren | Ebenfalls verworfen: Level und andere Profilparameter verlieren Verbindlichkeit. |
| Strikte Profil-Domains | Default: klare Zuordnung, homogene Packs, weniger Metadaten, besser vorhersagbare Eigenschaften; geringere globale Deduplizierung. |
| Pro-Datei-/Chunk-Auswahl durch Nutzer | Verworfen: übermäßige Granularität, komplexe Abhängigkeiten und Migration. |
| Codec Bundle pro Profil/Chunk | Verworfen: ein Bundle pro Version kann viele Domains bedienen. |
| Vollständiger lokaler Restore bei Migration | Nicht erforderlich: streaming-basiertes Recompression/Rechunking erhält Historie ohne volle lokale Kopie. |
| Routing auf Domain-Ebene | Verworfen: zwei Projekte gleicher Primärdomain sollen verschiedene Policies haben können. |
| Workspace-/Projekt-Routing | Gewählt als spätere opt-in-Erweiterung; physische Domains unverändert strikt. |
| Transitives Routing | Verworfen als implizites Verhalten; direkte Allowlist und tatsächliche Referenzen. |
| Routing zu anderen Projekten statt Domains | Später ggf. evaluieren; zunächst Domain als Ziel, Projekt/Workspace als Quelle der Policy. |
| Beliebige externe native Plugins | Nicht P0; langfristige Wiederherstellbarkeit und Sicherheit haben Vorrang. |

## 10. Aktualisierte Roadmap und konkreter nächster Schritt

**P0 (jetzt):** Ist-Code und Format prüfen; Profile/Domain-ID und explizite feste Referenzzuordnung als minimale Core-Abstraktionen implementieren; ZSTD + RAW-Fallback bestehend erhalten; LZ4 ergänzen, sobald der gemeinsame Codec-Vertrag stabil ist. Stabile versionierte Metadaten, Profile-Defaults und Ownership-/Workspace-/Projekt-Konfiguration. Domainbewusster Index und homogene Packs, soweit der bestehende Meilenstein bereits Packfiles nutzt; andernfalls Packformat als nächster isolierter Storage-Schritt planen. Strict Mode allein. Testbare eingebaute Codec-/Transform-Schnittstelle (identity transform genügt zunächst), keine dynamische ABI nötig. Decoder-/Versionsprüfung, keine unbeabsichtigten Fremdreferenzen. Backend-Qualifikation und konfliktbewusste Hydration vor Eviction. Der bestehende Single-Writer-Sicherheitsrahmen bleibt.

**P1:** Streaming-Recompression, verifizierter Profilwechsel aller retained Snapshots, Codec-/Profile-Abhängigkeitsinventar, sichere Deinstallation, integrierte reversible Transformationen, Benchmarking, UI/CLI-Profilwahl, portable Bundle-Verträge. GC erst nach Recovery-Qualifikation. Profilwechsel bestehender Projekte bis verfügbarer Migration blockieren oder ausdrücklich als nicht unterstützt melden.

**P2:** Workspace-/Projekt-Routing inklusive expliziter Fremdreferenzen, Soft/Hard Disconnect, domainübergreifende Reachability/GC, Rechunking historischer Revisionen, Format-Analyzer und AI-Profil-Evaluierung, externe Codec Bundles nur nach Vertrauens-/Portabilitätskonzept. P2 nicht zum Blocker für Ownership und sichere lokale Arbeitskopien machen.

**P3:** bedingtes Routing/Performance-Optimierung, GPU-Backends, komplexere AI-spezifische Verfahren und ggf. automatisierte Recompression. Keine lossy Kompression.

Konkreter Auftrag für die nächste Iteration:

1. Vorhandene Chunk-Key-, Manifest-, Revision-ID-, Codec- und Publish-Implementierungen sowie Tests inspizieren. Bericht mit bestätigten Tatsachen und Abweichungen aktualisieren.
2. Dokumentieren, wie der aktuelle ZSTD/RAW-Default als unveränderliches Legacy-Profil abgebildet wird. Keine unbekannten historischen Parameter erfinden. Wenn das Altformat Parameter nicht eindeutig dokumentiert, explizite Legacy-Domain mit tatsächlich nachweisbaren Eigenschaften; keine nachträgliche falsche Profilzuordnung.
3. Einen kleinen testbaren Strict-Profile-Meilenstein implementieren: zwei Profile (z. B. ZSTD 1 und 9), gleiche Originaldaten in beiden; Deduplizierung innerhalb jedes Profils, keine profilübergreifende Wiederverwendung; Restore/Verify aller Revisionen. Falls das vorhandene Storage-Format dafür geändert werden muss, neue versionierte Test-Repositories und explizite Kompatibilitätsgrenze; niemals alte Daten unbemerkt umschreiben. Alte Repositories mindestens unverändert erhalten und wenn möglich lesend unterstützen; Migration separat testen.
4. Persistente Workspace-Ownership und Filesystem-Backend-Qualifikation wie geplant fortsetzen. Projekt- und Workspace-Profileinstellung mit expliziter Vererbung vorbereiten; Routing-Konfiguration in P0 nicht aktivieren. Wenn Profilwechsel noch nicht implementiert ist, Änderungen bestehender Bindings verhindern.
5. Tests/Clippy und bestehende CLI-Roundtrips ausführen, Windows/SMB und Desktop-Build nur als bestanden melden, wenn tatsächlich ausgeführt. Fehlende Abhängigkeiten dokumentieren. Keine destruktiven Operationen freigeben, solange entsprechende Gates nicht bestanden sind.

## 11. Abnahmekriterien und Tests

| Test | Erwartetes Ergebnis |
|---|---|
| Gleiches Profil, zwei Projekte, gleicher Original-Chunk | Ein physischer Chunk pro Domain, beide restorebar |
| Unterschiedlicher ZSTD-Level, identischer Inhalt | Zwei physische Repräsentationen, gleicher Original-Hash, jeweils korrekte Profile-ID |
| Umgekehrte Archivierungsreihenfolge | Keine profilfremde Repräsentation; keine implizite Abhängigkeit von Reihenfolge |
| ZSTD/RAW-Fallback | Bitgenauer Roundtrip; tatsächliche RAW-Kennzeichnung; richtige Länge und Hash |
| Profil-ID | Kanonische Serialisierung reproduzierbar; Label-Wechsel ändert ID nicht, Level-/Dictionary-/Transform-Änderung schon |
| Pack-Homogenität (sobald Packs implementiert) | Fremdprofil wird abgewiesen; Index lässt sich aus Packmetadaten wiederherstellen |
| Unbekannte Profile/Decoder, beschädigte Header/Längen | Verständlicher Fehler vor destruktivem Restore; begrenzter Ressourcenverbrauch |
| Workspace-Vererbung | Projekt-Override und Default eindeutig; kein stiller Profilwechsel vorhandener Revisionen |
| Historische Revision | Unabhängig von neuen Einstellungen vollständig lesbar |
| Alte Test-Vaults | Nicht verändert; dokumentierte Lesekompatibilität oder klare Versionsablehnung |
| Migration (P1) | Alle historischen Inhalte und Metadaten erhalten; alter oder neuer vollständiger Stand nach Fault Injection |
| Routing (P2) | Nur explizite Ziel-Domains, primary-first, keine Transitivität, keine Pack-Mischung |
| Disconnect/GC (P2) | Soft erhält Historie, Hard migriert Referenzen, keine Löschung weiterhin referenzierter Chunks |
| Codec-Entfernung (P1/P2) | Blockiert bei tatsächlichen Restabhängigkeiten; erfolgreich nur nach vollständiger verifizierter Migration |

Benchmark-Erweiterung: ZSTD-Level 1/3/9/16, LZ4 und RAW; Spiele, Quellcode, BF16/FP32 Safetensors, quantisierte GGUF und reproduzierbare synthetische Daten. Tatsächliche Encoded Bytes einschließlich Metadaten, CPU-/RAM-Bedarf, Encode/Decode-Durchsatz, Restore-Zeit, Dedup-Verlust durch getrennte Domains und Mehrverbrauch bei Profilwechsel. Warm/Kaltcache und parallele Pipeline getrennt ausweisen. Keine Performanceversprechen ohne Messungen.

## 12. ADR-Register (Ergänzung und Korrekturen)

ADR-001–020 der ursprünglichen Gesprächsspezifikation gelten weiter, soweit nachfolgend nicht präzisiert. Insbesondere ADR-003/004 und §4 sind bezüglich globaler/adaptiver Deduplizierung zu aktualisieren; ADR-017 um die Unterscheidung Runtime/Storage-Format-Plugins ergänzen. Falls der aktuelle Checkout bereits andere ADR-Nummern vergeben hat, IDs konfliktfrei anpassen und Querverweise bewahren.

| ADR | Beschluss | Priorität |
|---|---|---|
| 021 | Strikte Deduplizierung innerhalb identischer Encoding Profiles, keine globale physische Dedup standardmäßig | P0 |
| 022 | Primärprofil nur auf Workspace-/Projektebene wählbar, Projekt-Override | P0 |
| 023 | Logischer Original-Hash unabhängig vom Encoding, physischer Schlüssel enthält Profile-ID | P0 |
| 024 | Decoder-Kompatibilität allein reicht nicht für gemeinsame Domain; persistenzrelevante Parameter bestimmen Profil | P0 |
| 025 | Codec Bundles versioniert und profilübergreifend gemeinsam genutzt; externe Artefakte bei Zulässigkeit einmal archivieren | P1/P2 |
| 026 | Streaming-Recompression ohne vollständigen lokalen Restore | P1 |
| 027 | Migration muss sämtliche erhaltenen Snapshots und deren Inhalte erhalten | P0 Invariante |
| 028 | Chunking-Profil unabhängig vom Encoding-Profil | P0 |
| 029 | Streaming-Rechunking mit neuen Manifesten/Storage-Mappings | P2 |
| 030 | Kein Entfernen erforderlicher Decoder/Transform/Dictionaries | P0 Invariante |
| 031 | Encoding Profiles unveränderlich, kanonisch und versioniert | P0 |
| 032 | Bestehendes Projektprofil nur explizit migrieren | P0 Invariante, P1 Funktion |
| 033 | Historische Referenzen eindeutig und unabhängig von aktuellen Settings; logische Historie bei Migration erhalten | P0 |
| 034 | Profilübergreifende Dedup standardmäßig deaktiviert | P0 |
| 035 | Physisch homogene Domains und Packfiles; keine Routing Policy in Domains | P0 |
| 036 | Routing-Policy auf Workspace-/Projektebene, Ziele zunächst Domains | P2 |
| 037 | Expliziter Projekt-Override inkl. leerer Allowlist; bidirektional nur über beidseitige Policies | P2 |
| 038 | Keine implizite Transitivität oder Rückfreigabe | P2 |
| 039 | Primary-first Lookup; neue Chunks ausschließlich im Primärprofil | P0/P2 |
| 040 | Tatsächliche Domain in Referenzen eindeutig persistieren, kompakte Tabellen möglich | P0 Basis/P2 Routing |
| 041 | Soft/Hard Disconnect auf Workspace-/Projektebene mit Snapshot-Erhaltung | P2 |
| 042 | Bedingtes Routing nach Messwerten, nicht als harte Performancegarantie | P3 |
| 043 | Vault-weite Reachability über tatsächliche Domain-Referenzen bei GC und Uninstall | P0 Invariante/P2 Routing |
| 044 | Gemeinsame Encoding-Metadaten auf Profil-/Pack-Ebene; individuelle Chunk-Metadaten minimal, recoveryfähig | P0 |
| 045 | Runtime Plugins vs. Storage Format Extensions; persistenzrelevante Erweiterungen unter strengem Kompatibilitätsvertrag | P0 Schnittstelle/P2 extern |
| 046 | Reversible Transformation vor Encoding, Original-Hash davor; keine verlustbehaftete Kompression | P0 Vertrag/P1 Filter |

## 13. Offene Punkte und ergänzende Sicherheitspräzisierungen

Gemeinsam entschieden sind insbesondere strikte profilbasierte Domains, Encoderwahl nur Workspace/Projekt, gemeinsame Codec-Bundles, direkte Recompression/Rechunking statt vollem Restore, späteres Routing als Workspace-/Projekt-Policy und homogene Packfiles. Die folgende Konkretisierung ist konservativer Implementierungsentwurf, nicht bereits getestetes Format: kanonische Profil-ID, Bundle-Trust/ABI, atomare Storage-Mapping-Generationen, Preflight und reader pins, explizite Legacy-Domain und konkrete Meilensteinabnahme. Diese mit dem bestehenden Code abgleichen und begründete Abweichungen dokumentieren.

Offen bleiben insbesondere Codec-Bundle-Format (native/WASM/Source), genaue Profilidentitätsfelder und Encoder-Upgrade-Regeln, binäres Layout, SMB-Atomarität/Power-Loss-Durability, historische Manifest-ID-Semantik, tatsächlich erzielbare Kompressions- und Decode-Leistung sowie konkrete externe Plugin-ABI. Keine der offenen Fragen rechtfertigt, sichere Workspace-Ownership und Backend-Qualifikation aufzuschieben. Definition of Done: kompilierbarer Code, reproduzierbare Tests, dokumentierte Einschränkungen, keine unbemerkte Formatmigration oder Datenlöschung.
