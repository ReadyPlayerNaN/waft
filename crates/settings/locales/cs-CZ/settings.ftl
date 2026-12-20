# waft-settings Czech translations

# Window & Navigation
settings-title = Nastavení
session-controls = Okna a obrazovky této relace
settings-window-title = Nastavení Waft
search-placeholder = Hledat nastavení…

# Sidebar categories
sidebar-connectivity = Připojení
sidebar-visual = Zobrazení
sidebar-feedback = Oznámení
sidebar-inputs = Vstupy
sidebar-info = Informace
sidebar-system = Systém
sidebar-automation = Automatizace

# Sidebar pages
settings-bluetooth = Bluetooth
settings-wifi = WiFi
settings-wired = Kabelové
settings-appearance = Vzhled
settings-display = Obrazovky
settings-notifications = Oznámení
settings-sounds = Zvuky
settings-keyboard = Klávesnice
settings-audio = Zvuk
settings-weather = Počasí
settings-power = Napájení
settings-plugins = Doplňky
settings-providers = Poskytovatelé AI
settings-online-accounts = Online účty
settings-scheduled-tasks = Plánované úlohy

# Poskytovatelé AI
providers-title = Poskytovatelé AI
providers-description = Vyberte, kteří dostupní poskytovatelé AI mají hlásit kvóty využití do Waftu.
providers-display-usage = Zobrazit využití
providers-display-leftover = Zobrazit zbývající kvótu
providers-display-remaining = Zobrazit zbývající kvótu
providers-display-mode-description = Je-li zapnuto, grafy kvót zobrazí zbývající kvótu; jinak zobrazí využití.
providers-available = Dostupný
providers-unavailable = Nedostupný
providers-credentials-found = Přihlašovací údaje nalezeny
providers-credentials-missing = Přihlašovací údaje nenalezeny
providers-configure = Nastavit přihlašovací údaje
providers-credentials-dialog-body = Waft načítá přihlašovací údaje z podporovaného CLI poskytovatele, místních souborů nebo proměnných prostředí. Nastavte poskytovatele mimo Waft a poté se vraťte sem; v případě potřeby restartujte jeho démona.
providers-credentials-dialog-footer = Waft přihlašovací údaje neukládá. Nevkládejte do tohoto dialogu tajné klíče.
providers-dialog-close = Zavřít
providers-help-claude = Claude: přihlaste se pomocí `claude` nebo nastavte ANTHROPIC_API_KEY.
providers-help-codex = Codex: spusťte `codex login` nebo nastavte OPENAI_API_KEY.
providers-help-cursor = Cursor: přihlaste se do Cursoru; kvóty načtou místní přihlašovací údaje Cursoru.
providers-help-deepseek = Nastavte DEEPSEEK_API_KEY nebo klíč uložte do ~/.deepseek.
providers-help-antigravity = Přihlaste se podporovaným klientem Gemini/Antigravity nebo nastavte GEMINI_API_KEY / GOOGLE_API_KEY.
providers-help-github-copilot = Přihlaste se pomocí OpenCode/Pi nebo nastavte GITHUB_COPILOT_TOKEN.
providers-help-grok = Přihlaste se podporovaným klientem Grok nebo nastavte XAI_MANAGEMENT_KEY / XAI_API_KEY.
providers-help-kimi = Přihlaste se pomocí Kimi CLI/OpenCode/Pi nebo nastavte KIMI_API_KEY / MOONSHOT_API_KEY.
providers-help-minimax = Přihlaste se pomocí OpenCode/Pi nebo nastavte MINIMAX_API_KEY.
providers-help-openrouter = Nastavte OPENROUTER_API_KEY nebo klíč uložte do ~/.openrouter.
providers-help-siliconflow = Nastavte SILICONFLOW_API_KEY nebo SILICON_FLOW_API_KEY.
providers-help-zai = Přihlaste se pomocí OpenCode/Pi nebo nastavte ZAI_API_KEY / ZHIPU_API_KEY.
providers-help-mimo = Nastavte MIMO_API_KEY nebo použijte podporovaný soubor s cookie či API klíčem MiMo.
providers-help-generic = Použijte podporované přihlášení CLI poskytovatele nebo proměnnou prostředí s API klíčem.

# Power
power-battery-section = Baterie
power-profile-section = Napájecí profil
power-profile-row = Profil
power-charge = Nabití
power-state = Stav
power-time = Čas
power-time-remaining = Zbývající čas
power-time-to-full = Čas do plného nabití
power-performance-degraded = Omezený výkon
power-empty-title = Žádné ovládání napájení
power-empty-description = Není dostupná baterie ani backend napájecích profilů.
power-profile-power-saver = Úsporný
power-profile-balanced = Vyvážený
power-profile-performance = Výkon
battery-unknown = Neznámý stav
battery-charging = Nabíjení
battery-discharging = Vybíjení
battery-empty = Vybito
battery-fully-charged = Plně nabito
battery-pending-charge = Čekání na nabíjení
battery-pending-discharge = Čekání na vybíjení
battery-time-remaining = zbývá { $time }
battery-time-to-full = { $time } do plného nabití
battery-time-less-than-minute = < 1min

# Audio
patchbay-title = Propojení zvukových zařízení
patchbay-help = Vyberte výstupní konektor a poté vstupní konektor. Výběrem již propojené dvojice spojení zrušíte.
patchbay-name = Název profilu
patchbay-save = Uložit zapojení jako profil…
patchbay-routing = Směrování zvuku
patchbay-active = Aktivní profil
patchbay-no-profile = Žádný aktivní profil
patchbay-switch = Přepnout profil
patchbay-unavailable = Propojení zařízení není k dispozici
patchbay-open = Otevřít patchbay
audio-default-output = Výchozí výstupní zařízení
audio-default-input = Výchozí vstupní zařízení
audio-device-choice = Zařízení
audio-streams = Zvuk aplikací
mixer-playback = Přehrávání
mixer-recording = Nahrávání
mixer-mute = Ztlumit
mixer-channels = Hlasitost jednotlivých kanálů
mixer-empty = Žádná aktivní aplikace
audio-no-device = Žádné dostupné zařízení
category-quick-settings = Rychlá nastavení
category-next-layout = Další rozložení
category-toggle-power = Zapnout / vypnout
patchbay-delete = Odstranit profil
patchbay-apply = Použít předvolbu
patchbay-auto = Použít automaticky pro tuto sestavu zařízení
patchbay-exact = Zapamatovat si mezilehlé sběrnice a přesné propojení kanálů
patchbay-connection = Rozlišovat připojení zařízení
audio-output-devices = Výstupní zařízení
audio-input-devices = Vstupní zařízení
audio-no-devices = Žádný zvuk
audio-no-devices-desc = Nebyla nalezena žádná zvuková zařízení
audio-default-device = Výchozí
audio-set-default = Nastavit jako výchozí
audio-card-profile = Profil
audio-card-port = Port
audio-card-mute = Ztlumit { $name }
audio-card-unmute = Zrušit ztlumení { $name }
audio-card-set-default-tooltip = Nastavit { $name } jako výchozí
audio-port-connected = Připojeno
audio-port-disconnected = Odpojeno
audio-virtual-devices = Virtuální zařízení
audio-create-virtual-sink = Vytvořit výstup
audio-create-virtual-source = Vytvořit vstup
audio-create-virtual-duplex = Vytvořit duplex
audio-remove-virtual-device = Odebrat
audio-virtual-action-failed = Akce selhala
audio-virtual-devices-empty = Žádná virtuální zařízení
audio-virtual-devices-empty-desc = Vytvořte virtuální zvukové výstupy a vstupy pro směrování nebo nahrávání
audio-create-device-title = Vytvořit virtuální zařízení
audio-create-device-label = Název zařízení
audio-create-device-label-placeholder = např. Virtuální mikrofon
audio-add-virtual-device = Přidat
audio-virtual-device-type = Typ zařízení
audio-virtual-type-sink = Výstup
audio-virtual-type-source = Vstup
audio-virtual-type-duplex = Duplexní zařízení

# Bluetooth -- Adapter
bt-adapter-enabled = Zapnuto
bt-adapter-discoverable = Viditelné
bt-adapter-device-name = Název zařízení
bt-adapter-stop-scanning = Zastavit hledání
bt-adapter-start-scanning = Zahájit hledání

# Bluetooth -- Devices
bt-paired-devices = Spárovaná zařízení
bt-no-paired-devices = Žádná spárovaná zařízení
bt-available-devices = Dostupná zařízení
bt-searching-devices = Hledání zařízení…
bt-start-scanning-hint = Spusťte hledání pro nalezení zařízení v okolí
bt-remove-device = Odebrat zařízení
bt-pair = Spárovat
bt-connected = Připojeno
bt-battery-pct = Připojeno · Baterie { $pct } %
bt-connecting = Připojování…
bt-cancel = Zrušit
bt-disconnecting = Odpojování…
bt-wait = Čekejte
bt-disconnected = Odpojeno
bt-connect = Připojit
bt-disconnect = Odpojit
bt-signal-excellent = Výborný signál
bt-signal-good = Dobrý signál
bt-signal-fair = Slušný signál
bt-signal-weak = Slabý signál

# WiFi -- Adapter
wifi-adapter-enabled = Zapnuto
wifi-adapter-scan = Hledat

# WiFi -- Networks
wifi-available-networks = Dostupné sítě
wifi-searching-networks = Vyhledávání sítí…
wifi-no-available-networks = Žádné sítě nenalezeny. Spusťte hledání pro nalezení sítí v okolí.
wifi-known-networks = Známé sítě
wifi-no-known-networks = Žádné známé sítě
wifi-connected = Připojeno
wifi-disconnect = Odpojit
wifi-connect = Připojit
wifi-password-title = Připojit k { $ssid }
wifi-password-body = Zadejte heslo pro tuto síť.
wifi-password-connect = Připojit
wifi-password-cancel = Zrušit
wifi-connecting = Připojování…
wifi-enterprise-not-supported = Podnikové sítě (802.1X) nejsou podporovány.
wifi-connection-failed = Připojení selhalo: { $error }

# WiFi -- Network Detail
wifi-detail-settings = Nastavení připojení
wifi-detail-autoconnect = Připojovat automaticky
wifi-detail-metered = Měřené připojení
wifi-detail-ip-config = Konfigurace IP
wifi-detail-ip-method = Metoda IP
wifi-detail-dns = DNS servery
wifi-detail-dns-placeholder = 8.8.8.8, 1.1.1.1
wifi-detail-forget = Zapomenout síť
wifi-detail-forget-confirm-title = Zapomenout síť?
wifi-detail-forget-confirm-body = Tato síť bude odebrána z uložených sítí. Pro opětovné připojení bude nutné znovu zadat heslo.
wifi-share = Sdílet
wifi-share-title = Sdílet { $ssid }
wifi-share-qr-description = Naskenujte tento QR kód jiným zařízením pro připojení k této síti.
wifi-metered-unknown = Neznámé
wifi-metered-yes = Ano
wifi-metered-no = Ne
wifi-metered-guess-yes = Pravděpodobně měřené
wifi-metered-guess-no = Pravděpodobně neměřené
wifi-ip-auto = Automaticky (DHCP)
wifi-ip-manual = Ručně
wifi-ip-link-local = Pouze Link-Local
wifi-ip-disabled = Zakázáno

# Wired
wired-connected = Připojeno
wired-ip-address = IP adresa
wired-gateway = Brána
wired-public-ip = Veřejná IP
wired-active = Aktivní
wired-disconnect = Odpojit
wired-connect = Připojit

# Display -- Brightness
display-builtin = Vestavěná obrazovka
display-external = Externí obrazovka
display-brightness = Jas

# Display -- Dark Mode
display-appearance = Vzhled
display-dark-mode = Tmavý režim

# Display -- Night Light
display-night-light = Noční světlo
display-night-light-toggle = Noční světlo
display-color-preset = Barevná předvolba
display-status = Stav
display-day = Den
display-night = Noc
display-default = Výchozí
display-next-transition = Další přechod

# Display -- Output
display-preferred = (Preferované)
display-output-name = Výstup: { $name }
display-connection = Připojení
display-physical-size = Fyzická velikost
display-resolution = Rozlišení
display-refresh-rate = Obnovovací frekvence
display-scale = Měřítko
display-rotation = Otočení
display-rotation-normal = Normální
display-rotation-90 = 90°
display-rotation-180 = 180°
display-rotation-270 = 270°
display-flip = Překlopit
display-flip-subtitle = Zrcadlově převrátit vodorovně
display-vrr = Proměnná obnovovací frekvence
display-apply = Použít
display-reset = Obnovit

# Display -- Sub-page navigation
display-dark-mode-settings = Nastavení tmavého režimu
display-night-light-settings = Nastavení nočního světla

# Display -- Accent Colour
display-accent-colour = Barva zvýraznění
display-accent-blue = Modrá
display-accent-teal = Šedozelená
display-accent-green = Zelená
display-accent-yellow = Žlutá
display-accent-orange = Oranžová
display-accent-red = Červená
display-accent-pink = Růžová
display-accent-purple = Fialová
display-accent-slate = Břidlicová

# Display -- Dark Mode Automation
display-dark-mode-automation = Automatika tmavého režimu
display-latitude = Zeměpisná šířka
display-longitude = Zeměpisná délka
display-auto-location = Automatická detekce polohy
display-dbus-api = Povolit D-Bus API
display-xdg-portal = Povolit XDG Portal

# Display -- Night Light Config
nlc-colors = Barvy
nlc-night-temp = Noční teplota
nlc-night-temp-sub = Teplota barvy v noci (K)
nlc-night-gamma = Noční gamma
nlc-night-gamma-sub = Korekce gama v noci (%)
nlc-day-temp = Denní teplota
nlc-day-temp-sub = Teplota barvy přes den (K)
nlc-day-gamma = Denní gamma
nlc-day-gamma-sub = Korekce gama přes den (%)
nlc-static-temp = Statická teplota
nlc-static-temp-sub = Teplota barvy ve statickém režimu (K)
nlc-static-gamma = Statická gamma
nlc-static-gamma-sub = Korekce gama ve statickém režimu (%)
nlc-timing = Časování
nlc-transition-mode = Režim přechodu
nlc-transition-mode-sub = Způsob určení časování den/noc
nlc-sunrise = Východ slunce
nlc-sunset = Západ slunce
nlc-transition-duration = Délka přechodu
nlc-transition-duration-sub = Délka barevného přechodu (minuty)
nlc-location = Poloha
nlc-latitude = Zeměpisná šířka
nlc-longitude = Zeměpisná délka
nlc-advanced = Pokročilé
nlc-backend = Backend
nlc-smoothing = Vyhlazování
nlc-smoothing-sub = Plynulé barevné přechody
nlc-startup-duration = Délka spuštění
nlc-startup-duration-sub = Délka přechodu při spuštění (sekundy)
nlc-shutdown-duration = Délka vypnutí
nlc-shutdown-duration-sub = Délka přechodu při vypnutí (sekundy)
nlc-adaptive-interval = Adaptivní interval
nlc-adaptive-interval-sub = Adaptivní interval aktualizace (milisekundy)
nlc-update-interval = Interval aktualizace
nlc-update-interval-sub = Běžný interval aktualizace (sekundy)
nlc-calculated-auto = Vypočteno automaticky
nlc-not-used = V tomto režimu se nepoužívá

# Keyboard
kb-layouts-title = Rozložení klávesnice
kb-layouts-desc = Nastavte dostupná rozložení klávesnice pro přepínání. Přetažením úchytu změňte pořadí.
kb-no-layouts = Žádná rozložení
kb-no-layouts-desc = Přidejte rozložení pro zahájení přepínání mezi klávesnicemi.
kb-add-layout = Přidat rozložení
kb-mode-external-file = Rozložení nastavena přes XKB soubor: { $path }. Změny vyžadují restart relace Niri.
kb-mode-external-file-no-path = Rozložení nastavena přes XKB soubor. Změny vyžadují restart relace Niri.
kb-mode-error = Chyba konfigurace: { $error }. Zkontrolujte ~/.config/niri/config.kdl
kb-mode-error-no-detail = Chyba konfigurace. Zkontrolujte ~/.config/niri/config.kdl
kb-mode-system-default = Používají se systémové výchozí hodnoty. Přidejte rozložení pro zahájení konfigurace.
kb-rename-layout = Přejmenovat rozložení
kb-remove-layout = Odebrat rozložení
kb-rename-dialog-heading = Přejmenovat rozložení
kb-rename-cancel = Zrušit
kb-rename-confirm = Přejmenovat
kb-rename-entry-title = Název rozložení
kb-add-dialog-heading = Přidat rozložení klávesnice
kb-add-cancel = Zrušit
kb-add-confirm = Přidat
kb-add-search-placeholder = Hledat rozložení...
kb-variant-button = Varianta rozložení
kb-variant-dialog-heading = Vybrat variantu
kb-variant-none = Výchozí (žádná varianta)
kb-variant-search-placeholder = Hledat varianty...
kb-variant-cancel = Zrušit
kb-variant-confirm = Vybrat
kb-active-layout = Aktivní rozložení

# Weather
weather-current = Aktuální počasí
weather-temperature = Teplota
weather-condition = Stav
weather-location = Poloha
weather-current-location = Aktuální poloha
weather-search-city = Hledat město
weather-search-results = Výsledky hledání
weather-settings = Nastavení
weather-temp-unit = Jednotka teploty
weather-update-interval = Interval aktualizace
weather-celsius = Celsius
weather-fahrenheit = Fahrenheit
weather-interval-5m = 5 minut
weather-interval-10m = 10 minut
weather-interval-30m = 30 minut
weather-interval-1h = 1 hodina
weather-no-locations = Nenalezena žádná místa
weather-clear = Jasno
weather-partly-cloudy = Polojasno
weather-cloudy = Zataženo
weather-fog = Mlha
weather-drizzle = Mrholení
weather-rain = Déšť
weather-freezing-rain = Mrznoucí déšť
weather-snow = Sníh
weather-thunderstorm = Bouřka

# Notifications -- DND
notif-dnd = Nerušit

# Notifications -- Active Profile
notif-active-profile = Aktivní profil
notif-profile = Profil

# Notifications -- Groups
notif-groups = Skupiny oznámení
notif-no-groups = Žádné skupiny oznámení
notif-no-groups-desc = Skupiny definují, která oznámení zachytit pomocí vzorů jako název aplikace, titulek nebo naléhavost. Vytvořte skupinu pro zahájení filtrování.
notif-group-order = Pořadí: { $order }
notif-match-all-and = Všechny odpovídají (AND)
notif-match-any-or = Jakýkoli odpovídá (OR)

# Notifications -- Fields
notif-field-app-name = Název aplikace
notif-field-app-id = ID aplikace
notif-field-title = Titulek
notif-field-body = Text
notif-field-category = Kategorie
notif-field-urgency = Naléhavost
notif-field-workspace = Pracovní plocha

# Notifications -- Operators
notif-op-equals = rovná se
notif-op-not-equals = nerovná se
notif-op-contains = obsahuje
notif-op-not-contains = neobsahuje
notif-op-starts-with = začíná na
notif-op-not-starts-with = nezačíná na
notif-op-ends-with = končí na
notif-op-not-ends-with = nekončí na
notif-op-matches-regex = odpovídá regexu
notif-op-not-matches-regex = neodpovídá regexu

# Notifications -- Profiles
notif-profiles = Profily
notif-no-profiles = Žádné profily
notif-no-profiles-desc = Profily kombinují skupiny s pravidly pro ovládání chování odpovídajících oznámení. Nejprve vytvořte skupiny, poté je přidejte do profilu.
notif-rule-default = Výchozí
notif-rule-on = Zapnuto
notif-rule-off = Vypnuto
notif-rule-hide = Skrýt
notif-rule-suppress-toast = Potlačit upozornění
notif-rule-suppress-sound = Potlačit zvuk
notif-rule-custom-sound = Vlastní zvuk
notif-add-group = Přidat skupinu
notif-profile-name = Název profilu
notif-create = Vytvořit
notif-cancel = Zrušit

# Notifications -- Group Form
notif-group-name = Název skupiny
notif-priority-order = Priorita pořadí
notif-save = Uložit
notif-delete = Smazat
notif-add-rule = Přidat pravidlo
notif-add-subgroup = Přidat podskupinu
notif-pattern-value = Hodnota

# Sounds -- Defaults
sounds-defaults = Výchozí zvuky
sounds-enable = Povolit zvuky oznámení
sounds-low-urgency = Nízká naléhavost
sounds-normal-urgency = Normální naléhavost
sounds-critical-urgency = Kritická naléhavost
sounds-custom = Vlastní...
sounds-custom-name = Název vlastního zvuku
sounds-preview = Přehrát zvuk

# Sounds -- XDG names
sounds-xdg-new-email = Nový e-mail
sounds-xdg-new-message = Nová zpráva
sounds-xdg-warning = Varování
sounds-xdg-bell = Zvonění
sounds-xdg-incoming-call = Příchozí hovor

# Sounds -- Gallery
sounds-gallery = Galerie zvuků
sounds-gallery-desc = Vlastní zvuky oznámení uložené v ~/.config/waft/sounds/
sounds-add-file = Přidat soubor se zvukem
sounds-remove = Odebrat zvuk
sounds-error-heading = Chyba

# Sounds -- Size
sounds-size-bytes = { $bytes } B
sounds-size-kb = { $size } KB
sounds-size-mb = { $size } MB

# Tapeta
settings-wallpaper = Tapeta
wallpaper-service = Služba
wallpaper-service-toggle = Služba tapet
wallpaper-current = Aktuální tapeta
wallpaper-current-path = Tapeta
wallpaper-none = Žádná tapeta nastavena
wallpaper-unavailable = awww/swww není nainstalováno nebo démon neběží
wallpaper-browse = Procházet…
wallpaper-browse-title = Vybrat obrázek tapety
wallpaper-image-files = Soubory obrázků
wallpaper-random = Náhodná
wallpaper-transition = Přechod
wallpaper-transition-type = Typ přechodu
wallpaper-transition-fps = FPS
wallpaper-transition-angle = Úhel
wallpaper-transition-angle-sub = Úhel ve stupních pro směrové přechody
wallpaper-transition-duration = Délka
wallpaper-transition-duration-sub = Délka přechodu v sekundách
wallpaper-mode = Režim
wallpaper-mode-static = Statický
wallpaper-mode-style-tracking = Sledování stylu
wallpaper-mode-style-tracking-sub = Sleduje tmavý/světlý režim
wallpaper-mode-day-tracking = Sledování denní doby
wallpaper-mode-day-tracking-sub = Sleduje denní dobu
wallpaper-mode-darkman-unavailable = Poskytovatel tmavého režimu není dostupný. Nainstalujte a spusťte darkman pro povolení sledování stylu.
wallpaper-current-segment = Aktuální segment
wallpaper-segment-early-morning = Časné ráno (4:30 - 7:30)
wallpaper-segment-morning = Ráno (7:30 - 12:00)
wallpaper-segment-afternoon = Odpoledne (12:00 - 17:00)
wallpaper-segment-evening = Večer (17:00 - 21:00)
wallpaper-segment-night = Noc (21:00 - 1:00)
wallpaper-segment-midnight-oil = Noční bdění (1:00 - 4:30)
wallpaper-subfolder-hint-style = Očekávané podsložky: dark/, light/
wallpaper-subfolder-hint-day = Očekávané podsložky: early-morning/, morning/, afternoon/, evening/, night/, midnight-oil/
wallpaper-config = Nastavení
wallpaper-dir = Adresář tapet
wallpaper-sync = Synchronizovat výstupy
wallpaper-sync-sub = Použít stejnou tapetu na všechny monitory
wallpaper-background-color = Barva pozadí
wallpaper-background-color-sub = Výchozí barva pozadí pracovní plochy, když není nastavena tapeta
wallpaper-background-color-clear = Vymazat

# Okna
settings-windows = Okna
windows-prefer-no-csd = Preferovat bez dekorací na straně klienta
windows-prefer-no-csd-sub = Požádat aplikace, aby vynechaly své dekorace, aby niri mohlo kreslit orámování oken
windows-derive-colors = Odvodit barvy z GTK motivu
windows-derive-colors-sub = Použít akcentovou barvu GTK pro orámování oken
windows-derive-colors-unavailable = Vyžadován plugin vzhledu GTK
windows-focus-ring = Zaostřovací kroužek
windows-border = Okraj
windows-shadow = Stín
windows-tab-indicator = Indikátor panelů
windows-gaps = Mezery
windows-struts = Okraje pracovní plochy
windows-enabled = Zapnuto
windows-width = Šířka
windows-active-color = Aktivní barva
windows-inactive-color = Neaktivní barva
windows-urgent-color = Naléhavá barva
windows-softness = Měkkost
windows-spread = Rozprostření
windows-offset-x = Vodorovný posun
windows-offset-y = Svislý posun
windows-color = Barva
windows-position = Pozice
windows-position-left = Vlevo
windows-position-right = Vpravo
windows-position-top = Nahoře
windows-position-bottom = Dole
windows-gap = Mezera
windows-corner-radius = Zaoblení rohů
windows-struts-left = Vlevo
windows-struts-right = Vpravo
windows-struts-top = Nahoře
windows-struts-bottom = Dole
windows-parse-error = Konfigurační soubor nelze zpracovat — úpravy zakázány
windows-reload-hint = Pro použití změn znovu načtěte konfiguraci niri

# Notifications -- Recording
notif-recording = Nahrávání oznámení
notif-recording-desc = Zaznamenávat všechna přijatá oznámení do souboru pro ladění. Oznámení mohou obsahovat citlivý obsah.

# Plugins
plugins-title = Doplňky
plugins-no-plugins = Žádné doplňky
plugins-no-plugins-desc = Démon neobjevil žádné doplňky.

# Spouštění
settings-startup = Spouštění
startup-entries = Spouštěcí aplikace
startup-add = Přidat aplikaci
startup-no-entries = Žádné spouštěcí aplikace
startup-parse-error = Konfigurační soubor nelze zpracovat — úpravy jsou zakázány
startup-entry-command = Příkaz
startup-entry-args = Argumenty
startup-edit = Upravit
startup-delete = Odebrat
startup-save = Uložit

# Projekty
settings-projects = Projekty
projects-list = Kontejner projektů
projects-add = Přidat projekt
projects-no-entries = Žádné projekty
projects-no-entries-desc = Přidejte projekt a otevřete jej, chcete-li přejít na jeho pracovní plochu v Niri.
projects-parse-error = Konfigurační soubor nelze zpracovat — úpravy jsou zakázány
projects-name = Název
projects-workspace = Název pracovní plochy (výchozí je název projektu)
projects-workspace-help = Otevřením projektu přejdete na jeho pracovní plochu v Niri. Pokud chybí, Waft ji vytvoří a znovu otevře zapamatované aplikace s nainstalovanými spouštěči.
projects-browser = Prohlížeč (příkaz, volitelné)
projects-env-hint = Proměnné prostředí pro procesy projektu — jeden pár KEY=VALUE na řádek.
projects-open = Otevřít projekt
projects-open-failed = Projekt se nepodařilo otevřít: { $error }
projects-open-process-failed = Příkaz Waft selhal.
projects-edit = Upravit
projects-delete = Odebrat
projects-save = Uložit

# Služby
settings-services = Služby
services-title = Uživatelské služby
services-no-services = Žádné služby
services-no-services-desc = Momentálně nejsou načteny žádné uživatelské systemd služby.
services-start = Spustit
services-stop = Zastavit
services-enable = Povolit
services-disable = Zakázat

# Klávesové zkratky
settings-keyboard-shortcuts = Klávesové zkratky
kb-shortcuts-add = Přidat zkratku
kb-shortcuts-no-entries = Žádné vlastní zkratky
kb-shortcuts-custom = Vlastní zkratky
kb-shortcuts-advanced = Pokročilé zkratky
kb-modifier-mod = Super
kb-modifier-shift = Shift
kb-modifier-ctrl = Ctrl
kb-modifier-alt = Alt
kb-key = Klávesa
kb-action = Akce
kb-action-spawn = Spustit příkaz
kb-allow-when-locked = Povolit při zamčení
kb-hotkey-title = Název v překryvném okně
kb-shortcuts-parse-error = Konfigurační soubor nelze zpracovat — úpravy jsou zakázány
kb-shortcuts-read-only = Pouze pro čtení
kb-shortcuts-cat-custom = Zkratky aplikací
kb-shortcuts-cat-focus = Zaměření
kb-shortcuts-cat-window = Okno
kb-shortcuts-cat-workspace = Pracovní plocha
kb-shortcuts-cat-layout = Rozložení
kb-shortcuts-cat-session = Relace
kb-shortcuts-cat-display = Displej
kb-shortcuts-cat-screenshot = Snímek obrazovky
kb-shortcuts-cat-other = Ostatní
kb-shortcuts-type-spawn = spustit

# Online Accounts
online-accounts-title = Účty
online-accounts-no-accounts = Žádné online účty
online-accounts-no-accounts-desc = Nejsou nakonfigurovány žádné online účty GNOME.
online-accounts-status-active = Aktivní
online-accounts-status-credentials-needed = Vyžadovány přihlašovací údaje
online-accounts-status-needs-attention = Vyžaduje pozornost
online-accounts-service-mail = Pošta
online-accounts-service-calendar = Kalendář
online-accounts-service-contacts = Kontakty
online-accounts-service-chat = Chat
online-accounts-service-files = Soubory
online-accounts-service-music = Hudba
online-accounts-service-photos = Fotky
online-accounts-service-ticketing = Lístky
online-accounts-remove-account = Odebrat účet
online-accounts-remove-confirm-title = Odebrat účet?
online-accounts-remove-confirm-body = Tento účet a jeho data budou z tohoto zařízení odebrány. Tuto akci nelze vrátit zpět.
online-accounts-add-account = Přidat účet…
online-accounts-add-account-title = Přidat účet
online-accounts-add-account-cancel = Zrušit
online-accounts-goa-not-running = Služba GNOME Online Accounts není dostupná.
online-accounts-loading = Načítání online účtů…
online-accounts-recovering = Obnovování spojení s online účty. Zobrazené údaje mohou být zastaralé.
online-accounts-unknown = Dostupnost účtů není u této verze pluginu známa.
online-accounts-unsupported = Služba účtů nepodporuje požadovanou operaci.
online-accounts-providers-unavailable = Účty jsou dostupné, ale načítání poskytovatelů není dokončeno.
online-accounts-providers-loading = Účty jsou dostupné; načítání podporovaných poskytovatelů…
online-accounts-providers-unsupported = Účty jsou dostupné, ale zjišťování poskytovatelů není podporováno. Použijte systémové nastavení účtů.
online-accounts-open-settings = Otevřít nastavení účtů
online-accounts-additional-services = Další služby a problémy s přihlášením spravujte v nastavení účtů.
online-accounts-action-pending = Provádění operace s účtem…
online-accounts-action-failed = Výsledek operace nelze potvrdit. Aktuální stav bude znovu načten.
online-accounts-action-timeout = Vypršel čas operace. Před dalším pokusem zkontrolujte aktuální stav.
online-accounts-launch-failed = Nastavení účtů nelze otevřít. Ověřte instalaci Nastavení GNOME a dostupnost grafického sezení.
online-accounts-locked = Tento účet je uzamčen správcem.
online-accounts-remove-confirm-title = Odebrat účet?
online-accounts-remove-confirm-body = Účet bude odebrán z tohoto počítače. U poskytovatele nebude smazán.

# Plánovač
scheduler-title = Plánované úlohy
scheduler-no-timers = Žádné plánované úlohy
scheduler-no-timers-desc = Přidejte úlohu pro spouštění příkazů podle plánu
scheduler-add-timer = Přidat časovač
scheduler-edit-timer = Upravit časovač
scheduler-delete-timer = Smazat časovač
scheduler-run-now = Spustit nyní
scheduler-enable = Povolit
scheduler-disable = Zakázat
scheduler-last-run = Poslední spuštění
scheduler-next-run = Další spuštění
scheduler-never = Nikdy
scheduler-tab-schedule = Plán
scheduler-tab-service = Služba
scheduler-calendar = Kalendářní
scheduler-relative = Relativní
scheduler-name = Název
scheduler-description = Popis
scheduler-command = Příkaz
scheduler-working-directory = Pracovní adresář
scheduler-on-calendar = Plánovací výraz
scheduler-persistent = Dohnat zmeškané spuštění
scheduler-on-boot-sec = Zpoždění po startu (sekundy)
scheduler-on-unit-active-sec = Opakovat každých (sekundy)
scheduler-environment = Proměnné prostředí
scheduler-after = Po (závislosti)
scheduler-restart = Politika restartu
scheduler-cpu-quota = Kvóta CPU
scheduler-memory-limit = Limit paměti
scheduler-restart-no = Nikdy
scheduler-restart-on-failure = Při selhání
scheduler-restart-always = Vždy
scheduler-action-failed = Akce selhala
scheduler-ok = OK
scheduler-frequency = Frekvence
scheduler-freq-minutely = Každou minutu
scheduler-freq-every-n-minutes = Každých N minut
scheduler-freq-hourly = Každou hodinu
scheduler-freq-daily = Denně
scheduler-freq-weekly = Týdně
scheduler-freq-monthly = Měsíčně
scheduler-freq-custom = Vlastní
scheduler-interval-minutes = Interval (minuty)
scheduler-time-of-day = Čas
scheduler-days-of-week = Dny v týdnu
scheduler-day-of-month = Den v měsíci
scheduler-custom-expression = Plánovací výraz (pokročilé)
scheduler-day-mon = Po
scheduler-day-tue = Út
scheduler-day-wed = St
scheduler-day-thu = Čt
scheduler-day-fri = Pá
scheduler-day-sat = So
scheduler-day-sun = Ne

# Airplane mode + tethering (WiFi page), VPN page
wifi-airplane = Režim letadla
wifi-airplane-hardware = Blokováno hardwarovým přepínačem
wifi-tethering = Tethering
vpn-none = Žádná VPN připojení
vpn-connecting = Připojování…
vpn-disconnecting = Odpojování…

# VPN page
settings-vpn = VPN
vpn-add = Přidat
vpn-import = Importovat VPN…
vpn-netbird-add = Přidat NetBird…
vpn-netbird-default = Netbird default
vpn-netbird-create = Přidat profil
vpn-netbird-name = Název profilu
vpn-netbird-url = Adresa serveru správy
vpn-netbird-switch = Přepnout na tento profil
vpn-netbird-cancel = Zrušit přihlášení
vpn-netbird-action-failed = Akce NetBird se nezdařila
vpn-netbird-close = Zavřít
vpn-netbird-remove-confirm = Profil NetBird bude odstraněn z tohoto počítače. NetBird může také zrušit registraci zařízení, ale úspěšné odstranění profilu nepotvrzuje zrušení registrace. Pokud je tento profil vybraný, Waft ho v případě potřeby odpojí a vybere výchozí profil, aniž by ho připojil.
vpn-import-cancel = Zrušit
vpn-config-filter = Konfigurační soubory VPN
vpn-remove = Odstranit profil

# VPN detail sub-page
vpn-name = Název
vpn-autoconnect = Automatické připojování
vpn-detail-general = Obecné
vpn-detail-wireguard = Nastavení WireGuard
vpn-detail-wireguard-hint = Platí pro první peer tunelu
vpn-address = Adresa
vpn-address-hint = Adresa tunelu ve tvaru CIDR, např. 10.0.0.2/32
vpn-dns = DNS
vpn-dns-hint = DNS servery, oddělené mezerami
vpn-endpoint = Endpoint
vpn-endpoint-hint = Endpoint peera, host:port
vpn-allowed-ips = Povolené IP
vpn-allowed-ips-hint = Povolené IP peera, oddělené čárkami
vpn-keepalive = Keepalive
vpn-mtu = MTU
vpn-apply = Použít
vpn-detail-remove = Odstranit profil
vpn-detail-remove-confirm-title = Odstranit VPN profil?
vpn-detail-remove-confirm-body = Konfigurace profilu bude odstraněna ze NetworkManageru. Nelze vrátit zpět.

settings-activity = Aktivita
activity-title = Sledování aktivity
activity-description = Volitelné zaznamenávání oken v popředí, idle a uzamčení, uložené lokálně pro časové výkazy.
activity-enable = Sledovat aktivitu
activity-enable-description = Zaznamenává, které okno je aktivní a kdy, včetně idle a uzamčení, do místní databáze. Pokud je vypnuto, nic se nezaznamenává.
activity-idle-threshold = Práh nečinnosti
activity-idle-threshold-description = Doba bez vstupu, než se relace započítá jako nečinná.
activity-log-titles = Zaznamenávat titulky oken
activity-log-titles-description = Změna titulku okna začíná nový segment. Potřebné k rozlišení úkolů v rámci jedné aplikace.
activity-retention = Uchovávat data
activity-retention-description = Starší záznamy se automaticky mažou.
activity-days = dní
activity-status-group = Aktuální stav
activity-status-current = Aktuálně
activity-status-idle = Nečinná
activity-status-locked = Uzamčená
activity-status-active = Aktivní
activity-status-not-tracking = Nesleduje se
activity-status-unavailable = Démon aktivity neběží
activity-today = Aktivní dnes
activity-work-apps-title = Pracovní aplikace
activity-work-apps-description = Aktivní čas těchto aplikací se počítá jako práce. Vše ostatní se počítá jako ostatní.
activity-work-apps-add = Přidat aplikaci (app_id)
activity-work-apps-remove = Odebrat z práce
activity-today-work = Práce dnes

projects-save-failed = Uložení selhalo: { $error }

projects-delete-confirm-title = Odebrat projekt?
projects-delete-confirm-body = Položka „{ $name }“ (prohlížeč, prostředí, pracovní plocha) bude odstraněna z konfigurace. Zaznamenaná historie si své řádky ponechá.
