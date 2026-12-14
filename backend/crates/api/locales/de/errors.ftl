# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: glm-5.3-flash-flex (neuralwatt)
# Co-authored-by: space-bunny-free (opencode-go)
# Co-authored-by: kimi-k3 (neuralwatt)
# Co-authored-by: omen-alpha (opencode-go)
# Co-authored-by: deepseek-v4-flash (neuralwatt)
# Co-authored-by: deepseek-v4.1-flash (opencode-go)

# Problem-detail messages (ADR-031 D5). One message per registered
# problem code; the key is derived 1:1 from the code
# ({code} -> problem-{code with dashes}). Standard Fluent syntax only
# (Pontoon/Weblate-importable verbatim).

problem-ai-config-already-revoked =
    Die KI-Konfiguration wurde bereits widerrufen.

problem-ai-config-empty-model =
    Das KI-Modell darf nicht leer sein.

problem-ai-config-empty-prompt =
    Der KI-Prompt darf nicht leer sein.

problem-ai-config-empty-provider =
    Es muss ein KI-Anbieter ausgewählt werden.

problem-ai-config-empty-vault-key =
    Der KI-Vault-Schlüsselverweis darf nicht leer sein.

problem-ai-config-not-found =
    KI-Konfiguration nicht gefunden.

problem-ai-config-provider-mismatch =
    Der KI-Anbieter kann nicht geändert werden.

problem-ai-config-forbidden =
    Für die Verwaltung der KI-Konfiguration ist eine Administratorrolle erforderlich.

problem-ai-config-vault-key-forbidden =
    Die referenzierte Berechtigung gehört nicht zu Ihnen.

problem-ai-config-decision-provider-unsupported =
    Dieser Anbieter stellt keine Entscheidungsmodelle bereit.

problem-ai-config-decision-incomplete =
    Die Entscheidungsmodell-Konfiguration ist unvollständig — Anbieter, Modell und Berechtigung müssen gemeinsam gesetzt werden.

problem-ai-config-decision-model-empty =
    Das Entscheidungsmodell darf nicht leer sein.

problem-ai-config-decision-model-unknown =
    Das Entscheidungsmodell ist für diesen Anbieter nicht freigegeben.

problem-ai-config-decision-vault-key-empty =
    Die Berechtigungsreferenz des Entscheidungsmodells darf nicht leer sein.

problem-ai-config-reasoning-effort-unsupported =
    Das gewählte Modell unterstützt diese Denk-Intensität nicht. Bitte eine andere Stufe wählen oder die Voreinstellung des Anbieters verwenden.

problem-ai-config-vision-incomplete =
    Die Vision-Konfiguration ist unvollständig — Anbieter, Modell und Berechtigung müssen gemeinsam gesetzt werden (oder alle drei leer bleiben, dann nutzt der Import das Assistenten-Modell).

problem-ai-config-vision-provider-unsupported =
    Dieser Anbieter darf keine Seitenbilder erhalten. Für den Bildpfad ist ein Anbieter mit Null-Aufbewahrung, ohne Training auf Eingaben und mit EU-Datenhaltung nötig — der Import verweigert das Speichern, damit kein bezahlter Seitenaufruf scheitert.

problem-ai-config-vision-model-empty =
    Das Vision-Modell darf nicht leer sein.

problem-ai-config-vision-vault-key-empty =
    Die Berechtigungsreferenz des Vision-Modells darf nicht leer sein.

problem-ai-config-vision-vault-key-mismatch =
    Diese Berechtigung gehört zu einem anderen Anbieter. Die Assistenten-Berechtigung darf nur dann für Vision wiederverwendet werden, wenn beide denselben Anbieter nutzen.

problem-ai-config-vision-model-unknown =
    Dieses Vision-Modell ist für den gewählten Anbieter nicht freigegeben. Bitte ein Modell aus der Liste des Anbieters wählen — ein Textmodell kann keine Seitenbilder lesen.

problem-ai-config-extraction-model-out-of-band =
    Das Modell {$model} liegt gemessen außerhalb des Extraktions-Bands: am Referenzdokument hat es dieselben Extraktionsprüfungen nicht bestanden, die die übrigen kuratierten Modelle bestehen. Bitte ein Modell wählen, das der Katalog als extraktionstauglich kennzeichnet — am Import selbst ändert sich nichts.

problem-ai-import-disabled =
    Der KI-Import ist auf dieser Instanz nicht aktiviert.

problem-ai-import-forbidden =
    Sie sind nicht berechtigt, diesen KI-Importauftrag zu verwenden.

problem-ai-import-llm-provider-unavailable =
    Der KI-Anbieter ist derzeit nicht erreichbar. Das liegt nicht an Ihrem Dokument und nicht an Ihrer Konfiguration – warten Sie die nächste Wiederholung ab.

problem-ai-import-provider-quota-exhausted =
    Das Guthaben bzw. Kontingent Ihres KI-Anbieters ist aufgebraucht. Das liegt nicht an Ihrem Dokument – laden Sie Guthaben nach oder wechseln Sie in den Einstellungen zu einem anderen Anbieter. Automatische Wiederholungen helfen hier nicht.

problem-ai-import-not-found =
    Dieser KI-Importauftrag existiert nicht.

problem-ai-import-job-not-deletable =
    Dieser Import wird noch verarbeitet und kann noch nicht gelöscht werden. Versuchen Sie es erneut, sobald er abgeschlossen ist.

problem-ai-import-scope-mismatch =
    Die angegebene Season besitzt den aktiven Block dieses Imports nicht. Wählen Sie die gewünschte Season erneut, damit die App auf deren Block wechselt, und versuchen Sie es noch einmal.

problem-ai-import-target-missing =
    Für diesen Import ist noch kein Zielblock gewählt. Wählen Sie den Block, in den die Episoden, Szenen und Drehtage gehören, und starten Sie den Import danach erneut.

problem-ai-import-target-immutable =
    Das Importziel steht bereits fest und lässt sich nicht mehr ändern. Für einen anderen Zielblock starten Sie bitte einen neuen Import.

problem-ai-import-unsupported-media-type =
    Dieser Dokumenttyp wird für den KI-Import nicht unterstützt.

problem-ai-import-apply-blocked =
    Der Vorschau sind noch ungelöste Prüffragen zugeordnet. Bestätigen Sie diese im Übernehmen-Bildschirm und versuchen Sie es erneut.

problem-ai-import-apply-in-flight =
    Für diesen Import läuft bereits eine Übernahme. Verfolgen Sie deren Fortschritt; ein zweiter Start ist erst danach möglich.

problem-ai-import-apply-missing-mapping =
    Eine Skriptzeile hat keine Prüfentscheidung. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-missing-episode-group =
    Ein Episoden-Ziel passt nicht mehr zur Vorschau. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-unknown-continuity-candidate =
    Ein Kostümvorschlag passt nicht mehr zur Vorschau. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-missing-shooting-day-group =
    Eine Drehtag-Gruppe hat keine Prüfentscheidung. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-contradictory-outcome =
    Die Übernahme gilt als unverändert, meldet aber eine Editierdistanz ungleich null. Laden Sie die Vorschau neu und prüfen Sie die Entscheidungen erneut.

problem-ai-import-apply-duplicate-mapping =
    Eine Skriptzeile wurde doppelt entschieden. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-mapping-count-exceeded =
    Die Übernahme entscheidet mehr Skriptzeilen, als die Vorschau enthält. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-outfit-decision-count-exceeded =
    Die Übernahme entscheidet mehr Kostümzeilen, als die Vorschau enthält. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-episode-group-count-exceeded =
    Die Übernahme entscheidet mehr Episoden-Gruppen, als die Vorschau enthält. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-duplicate-episode-group =
    Eine Episoden-Gruppe wurde doppelt entschieden. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-unknown-episode-group =
    Die Übernahme entscheidet eine Episoden-Gruppe, die die Vorschau nicht enthält. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-duplicate-create-number =
    Zwei Episoden-Gruppen legen dieselbe Episodennummer an. Vergeben Sie jeder Gruppe eine eigene Nummer und versuchen Sie es erneut.

problem-ai-import-apply-unknown-acknowledgement =
    Eine bestätigte Prüffrage ist in der Vorschau nicht mehr vorhanden. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-shooting-day-group-count-exceeded =
    Die Übernahme entscheidet mehr Drehtag-Gruppen, als die Vorschau enthält. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-duplicate-shooting-day-group =
    Eine Drehtag-Gruppe wurde doppelt entschieden. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-ai-import-apply-unknown-shooting-day-group =
    Die Übernahme entscheidet eine Drehtag-Gruppe, die die Vorschau nicht enthält. Laden Sie die Vorschau neu und übernehmen Sie erneut.

problem-shooting-day-target-wrapped =
    Der Zieltag ist bereits abgeschlossen (wrapped). Ein geplanter Drehtag kann nicht auf einen abgeschlossenen Tag verschmolzen werden.

problem-shooting-day-episode-mismatch =
    Quelle und Ziel gehören zu verschiedenen Episoden. Drehtage können nur innerhalb einer Episode verschmolzen werden.

problem-ai-config-version-mismatch =
    Die KI-Konfiguration wurde zwischenzeitlich geändert. Aktualisieren Sie die Bearbeitung und wiederholen Sie den Vorgang.

problem-auth-idp-unavailable =
    Der Identitätsanbieter ist derzeit nicht erreichbar.

problem-auth-invalid-active-block =
    Der X-Active-Block-Header ist ungültig.

problem-auth-missing-active-block =
    Der X-Active-Block-Header fehlt.

problem-auth-unauthenticated =
    Authentifizierung erforderlich. Bitte melden Sie sich an.

problem-block-not-found =
    Block nicht gefunden.

problem-block-number-already-exists =
    Für diese Serie existiert bereits ein Block mit dieser Nummer.

problem-block-validation =
    Die Block-Anfrage ist nicht gültig.

problem-character-not-found =
    Charakter nicht gefunden.

problem-character-validation =
    Die Charakter-Anfrage ist nicht gültig.

problem-concurrency-version-mismatch =
    Die Daten wurden zwischenzeitlich geändert. Bitte neu laden und erneut versuchen (erwartet: { $expected_version }, aktuell: { $current_version }).

problem-costume-category-archived =
    Die Kostümkategorie ist archiviert und kann nicht mehr geändert werden.

problem-costume-category-not-found =
    Kostümkategorie nicht gefunden.

problem-costume-category-season-mismatch =
    Die Kostümkategorie gehört zu einer Staffel außerhalb des Repertoires dieses Kleidungsstücks.

problem-costume-category-validation =
    Die Kostümkategorie-Anfrage ist nicht gültig.

problem-piece-detail-not-found =
    Kleidungsstück-Detail nicht gefunden.

problem-piece-not-found =
    Kleidungsstück nicht gefunden.

problem-piece-validation =
    Die Anfrage zum Kleidungsstück ist nicht gültig.

problem-piece-container-unresolved =
    Das Kleidungsstück ist keiner Staffel im Repertoire zugeordnet — sein zugehöriger Container kann nicht ermittelt werden. Laden Sie die Garderobenliste neu und versuchen Sie es erneut.

problem-outfit-not-found =
    Outfit nicht gefunden.

problem-outfit-validation =
    Die Outfit-Anfrage ist nicht gültig.

problem-domain-conflict =
    Der Vorgang steht im Konflikt mit dem aktuellen Zustand.

problem-domain-forbidden =
    Sie sind nicht berechtigt, diese Aktion auszuführen.

problem-domain-not-found =
    Die angeforderte Ressource wurde nicht gefunden.

problem-domain-service-unavailable =
    Der Dienst ist derzeit nicht verfügbar.

problem-dependency-auth-failed =
    Eine vorgelagerte Abhängigkeit hat die konfigurierten Zugangsdaten abgelehnt.

problem-report-renderer-unavailable =
    Berichts-Downloads sind derzeit nicht verfügbar.

problem-domain-validation =
    Die Anfrage ist nicht gültig.

problem-episode-not-found =
    Episode nicht gefunden.

problem-episode-number-already-exists =
    Für diese Serie existiert bereits eine Episode mit dieser Nummer.

problem-episode-validation =
    Die Episode-Anfrage ist nicht gültig.

problem-http-bad-json-body =
    Der Anforderungstext ist kein gültiges JSON.

problem-http-bad-path-param =
    Ungültiger Pfadparameter.

problem-http-bad-query-param =
    Ungültiger oder fehlender Query-Parameter.

problem-http-bad-request =
    Ungültige Anfrage.

problem-http-internal-error =
    Interner Serverfehler.

problem-http-payload-too-large =
    Die Anfrage überschreitet das zulässige Größenlimit.

problem-http-request-timeout =
    Die Verarbeitung der Anfrage hat das Zeitlimit überschritten.

problem-http-route-not-found =
    Die angeforderte Route existiert nicht.

problem-http-unsupported-media-type =
    Nicht unterstützter Medientyp.

problem-membership-already-invited =
    Für diese Person besteht bereits eine Einladung.

problem-membership-bootstrap-not-allowed =
    Das Bootstrap ist nur für einen leeren Block zulässig.

problem-membership-missing-actor =
    Für diesen Vorgang ist ein angemeldeter Benutzer erforderlich.

problem-membership-no-pending-invitation =
    Es liegt keine offene Einladung vor.

problem-membership-not-active-member =
    Sie sind kein aktives Mitglied dieses Blocks.

problem-membership-not-found =
    Mitgliedschaft nicht gefunden.

problem-membership-validation =
    Die Mitgliedschafts-Anfrage ist nicht gültig.

problem-photo-already-deleted =
    Das Foto wurde bereits gelöscht.

problem-photo-not-found =
    Foto nicht gefunden.

problem-photo-validation =
    Die Foto-Anfrage ist nicht gültig.

problem-scene-shoot-already-linked =
    Das Kontinuitätsfoto ist bereits mit dieser Aufnahme verknüpft.

problem-scene-shoot-already-started =
    Die Aufnahme wurde bereits gestartet.

problem-scene-shoot-not-found =
    Aufnahme nicht gefunden.

problem-scene-shoot-note-not-found =
    Notiz nicht gefunden.

problem-scene-shoot-pair-already-exists =
    Für dieses Szenen-Drehtag-Paar existiert bereits eine Aufnahme.

problem-scene-shoot-planned-order-frozen =
    Die geplante Reihenfolge ist eingefroren, nachdem Ausführungsdaten erfasst wurden.

problem-scene-shoot-shooting-day-wrapped =
    Der Drehtag wurde abgeschlossen; Ausführungen sind eingefroren. Planung bleibt möglich.

problem-scene-shoot-terminal-state =
    Die Aufnahme befindet sich in einem Endzustand.

problem-scene-shoot-validation =
    Die Aufnahme-Anfrage ist nicht gültig.

problem-scene-already-scheduled =
    Die Szene ist bereits auf einem anderen Drehtag eingeplant (Drehtag { $offending_shooting_day_id }).

problem-scene-character-already-assigned =
    Der Charakter ist dieser Szene bereits zugeordnet.

problem-scene-character-not-in-scene =
    Der Charakter ist dieser Szene nicht zugeordnet.

problem-scene-beat-not-found =
    Für diesen Charakter existiert kein Kostümeintrag an dieser Position.

problem-scene-character-not-found =
    Charakter nicht gefunden.

problem-scene-not-found =
    Szene nicht gefunden.

problem-scene-not-scheduled =
    Die Szene ist an diesem Drehtag nicht eingeplant.

problem-scene-validation =
    Die Szenen-Anfrage ist nicht gültig.

problem-season-not-found =
    Staffel nicht gefunden.

problem-season-number-already-exists =
    Für diese Serie existiert bereits eine Staffel mit dieser Nummer.

problem-season-archived =
    Die Staffel ist archiviert und kann nicht mehr geändert werden.

problem-season-validation =
    Die Staffel-Anfrage ist nicht gültig.

problem-settings-already-revoked =
    Die Anmeldedaten wurden bereits widerrufen.

problem-settings-empty-provider =
    Der Anbieter darf nicht leer sein.

problem-settings-empty-vault-key =
    Der Vault-Schlüsselverweis darf nicht leer sein.

problem-settings-not-found =
    Anmeldedaten nicht gefunden.

problem-settings-provider-mismatch =
    Der Anbieter kann während der Rotation nicht gewechselt werden.

problem-settings-forbidden =
    Für die Verwaltung der Einstellungs-Anmeldedaten ist eine Administratorrolle erforderlich.

problem-settings-binding-forbidden =
    Diese Anmeldedaten gehören nicht zu Ihnen.

problem-shooting-day-archived =
    Der Drehtag ist archiviert und kann nicht mehr geändert werden.

problem-shooting-day-duplicate-order-key =
    Dieser Sortierschlüssel existiert bereits für die Episode.

problem-shooting-day-not-found =
    Drehtag nicht gefunden.

problem-shooting-day-validation =
    Die Drehtag-Anfrage ist nicht gültig.
