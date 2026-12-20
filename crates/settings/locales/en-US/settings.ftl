# waft-settings English translations

# Window & Navigation
settings-title = Settings
session-controls = Session windows and displays
settings-window-title = Waft Settings
search-placeholder = Search settings…

# Sidebar categories
sidebar-connectivity = Connectivity
sidebar-visual = Visual
sidebar-feedback = Feedback
sidebar-inputs = Inputs
sidebar-info = Info
sidebar-system = System
sidebar-automation = Automation

# Sidebar pages
settings-bluetooth = Bluetooth
settings-wifi = WiFi
settings-wired = Wired
settings-appearance = Appearance
settings-display = Display
settings-notifications = Notifications
settings-sounds = Sounds
settings-keyboard = Keyboard
settings-audio = Audio
settings-weather = Weather
settings-power = Power
settings-plugins = Plugins
settings-providers = AI Providers
settings-online-accounts = Online Accounts
settings-scheduled-tasks = Scheduled Tasks

# AI Providers
providers-title = AI Providers
providers-description = Choose which available AI providers report usage quotas to Waft.
providers-display-usage = Display usage
providers-display-leftover = Display leftover
providers-display-remaining = Show remaining quota
providers-display-mode-description = When enabled, quota graphs show remaining quota; when disabled, they show usage.
providers-available = Available
providers-unavailable = Not available
providers-credentials-found = Credentials found
providers-credentials-missing = No credentials found
providers-configure = Configure credentials
providers-credentials-dialog-body = Waft reads credentials from the provider's supported CLI, local auth files, or environment variables. Configure the provider outside Waft, then return here and restart the provider daemon if needed.
providers-credentials-dialog-footer = Credentials are never stored by Waft. Do not paste secret keys into this dialog.
providers-dialog-close = Close
providers-help-claude = Claude: sign in with `claude` or set ANTHROPIC_API_KEY.
providers-help-codex = Codex: run `codex login` or set OPENAI_API_KEY.
providers-help-cursor = Cursor: sign in to Cursor; quotas reads the local Cursor credentials.
providers-help-deepseek = Set DEEPSEEK_API_KEY or save it in ~/.deepseek.
providers-help-antigravity = Sign in with the supported Gemini/Antigravity client, or set GEMINI_API_KEY / GOOGLE_API_KEY.
providers-help-github-copilot = Sign in with OpenCode/Pi or set GITHUB_COPILOT_TOKEN.
providers-help-grok = Sign in with the supported Grok client, or set XAI_MANAGEMENT_KEY / XAI_API_KEY.
providers-help-kimi = Sign in with the Kimi CLI/OpenCode/Pi, or set KIMI_API_KEY / MOONSHOT_API_KEY.
providers-help-minimax = Sign in with OpenCode/Pi, or set MINIMAX_API_KEY.
providers-help-openrouter = Set OPENROUTER_API_KEY or save it in ~/.openrouter.
providers-help-siliconflow = Set SILICONFLOW_API_KEY or SILICON_FLOW_API_KEY.
providers-help-zai = Sign in with OpenCode/Pi, or set ZAI_API_KEY / ZHIPU_API_KEY.
providers-help-mimo = Set MIMO_API_KEY or save a supported cookie/API key in the local MiMo credential file.
providers-help-generic = Use the provider's supported CLI login or API-key environment variable.

# Power
power-battery-section = Battery
power-profile-section = Power Profile
power-profile-row = Profile
power-charge = Charge
power-state = State
power-time = Time
power-time-remaining = Time Remaining
power-time-to-full = Time to Full
power-performance-degraded = Performance Limited
power-empty-title = No Power Controls
power-empty-description = No battery or power profile backend is currently available.
power-profile-power-saver = Power Saver
power-profile-balanced = Balanced
power-profile-performance = Performance
battery-unknown = Unknown
battery-charging = Charging
battery-discharging = Discharging
battery-empty = Empty
battery-fully-charged = Fully charged
battery-pending-charge = Pending charge
battery-pending-discharge = Pending discharge
battery-time-remaining = { $time } remaining
battery-time-to-full = { $time } to full
battery-time-less-than-minute = < 1min

# Audio
patchbay-title = Audio patchbay
patchbay-help = Select an output socket, then an input socket to connect them. Select a connected pair to disconnect it.
patchbay-name = Preset name
patchbay-save = Save routing as a profile…
patchbay-routing = Audio routing
patchbay-active = Active profile
patchbay-no-profile = No active profile
patchbay-switch = Switch profile
patchbay-unavailable = Audio patchbay unavailable
patchbay-open = Open patchbay
audio-default-output = Default output device
audio-default-input = Default input device
audio-device-choice = Device
audio-streams = Application audio
mixer-playback = Playback
mixer-recording = Recording
mixer-mute = Mute
mixer-channels = Channel volumes
mixer-empty = No active application
audio-no-device = No device available
category-quick-settings = Quick settings
category-next-layout = Next layout
category-toggle-power = Toggle power
patchbay-delete = Delete preset
patchbay-apply = Apply preset
patchbay-auto = Automatically recall for this hardware setup
patchbay-exact = Remember intermediate buses and exact channel connections
patchbay-connection = Match this device’s connection
audio-output-devices = Output Devices
audio-input-devices = Input Devices
audio-no-devices = No Audio
audio-no-devices-desc = No audio devices detected
audio-default-device = Default
audio-set-default = Set as Default
audio-card-profile = Profile
audio-card-port = Port
audio-card-mute = Mute { $name }
audio-card-unmute = Unmute { $name }
audio-card-set-default-tooltip = Set { $name } as default
audio-port-connected = Connected
audio-port-disconnected = Disconnected
audio-virtual-devices = Virtual Devices
audio-create-virtual-sink = Create Sink
audio-create-virtual-source = Create Source
audio-create-virtual-duplex = Create Duplex
audio-remove-virtual-device = Remove
audio-virtual-action-failed = Action failed
audio-virtual-devices-empty = No Virtual Devices
audio-virtual-devices-empty-desc = Create virtual audio sinks and sources for routing or recording
audio-create-device-title = Create Virtual Device
audio-create-device-label = Device Label
audio-create-device-label-placeholder = e.g. Virtual Microphone
audio-add-virtual-device = Add
audio-virtual-device-type = Device Type
audio-virtual-type-sink = Output Sink
audio-virtual-type-source = Input Source
audio-virtual-type-duplex = Duplex Device

# Bluetooth -- Adapter
bt-adapter-enabled = Enabled
bt-adapter-discoverable = Discoverable
bt-adapter-device-name = Device Name
bt-adapter-stop-scanning = Stop Scanning
bt-adapter-start-scanning = Start Scanning

# Bluetooth -- Devices
bt-paired-devices = Paired Devices
bt-no-paired-devices = No paired devices
bt-available-devices = Available Devices
bt-searching-devices = Searching for devices…
bt-start-scanning-hint = Start scanning to discover nearby devices
bt-remove-device = Remove device
bt-pair = Pair
bt-connected = Connected
bt-battery-pct = Connected · Battery { $pct }%
bt-connecting = Connecting…
bt-cancel = Cancel
bt-disconnecting = Disconnecting…
bt-wait = Wait
bt-disconnected = Disconnected
bt-connect = Connect
bt-disconnect = Disconnect
bt-signal-excellent = Excellent signal
bt-signal-good = Good signal
bt-signal-fair = Fair signal
bt-signal-weak = Weak signal

# WiFi -- Adapter
wifi-adapter-enabled = Enabled
wifi-adapter-scan = Scan

# WiFi -- Networks
wifi-available-networks = Available Networks
wifi-searching-networks = Searching for networks…
wifi-no-available-networks = No networks found. Search to discover nearby networks.
wifi-known-networks = Known Networks
wifi-no-known-networks = No known networks
wifi-connected = Connected
wifi-disconnect = Disconnect
wifi-connect = Connect
wifi-password-title = Connect to { $ssid }
wifi-password-body = Enter the password for this network.
wifi-password-connect = Connect
wifi-password-cancel = Cancel
wifi-connecting = Connecting…
wifi-enterprise-not-supported = Enterprise (802.1X) networks are not supported.
wifi-connection-failed = Connection failed: { $error }

# WiFi -- Network Detail
wifi-detail-settings = Connection Settings
wifi-detail-autoconnect = Connect automatically
wifi-detail-metered = Metered connection
wifi-detail-ip-config = IP Configuration
wifi-detail-ip-method = IP method
wifi-detail-dns = DNS servers
wifi-detail-dns-placeholder = 8.8.8.8, 1.1.1.1
wifi-detail-forget = Forget Network
wifi-detail-forget-confirm-title = Forget Network?
wifi-detail-forget-confirm-body = This network will be removed from your saved networks. You will need to re-enter the password to connect again.
wifi-share = Share
wifi-share-title = Share { $ssid }
wifi-share-qr-description = Scan this QR code with another device to connect to this network.
wifi-metered-unknown = Unknown
wifi-metered-yes = Yes
wifi-metered-no = No
wifi-metered-guess-yes = Assumed metered
wifi-metered-guess-no = Assumed not metered
wifi-ip-auto = Automatic (DHCP)
wifi-ip-manual = Manual
wifi-ip-link-local = Link-Local Only
wifi-ip-disabled = Disabled

# Wired
wired-connected = Connected
wired-ip-address = IP Address
wired-gateway = Gateway
wired-public-ip = Public IP
wired-active = Active
wired-disconnect = Disconnect
wired-connect = Connect

# Display -- Brightness
display-builtin = Built-in display
display-external = External display
display-brightness = Brightness

# Display -- Dark Mode
display-appearance = Appearance
display-dark-mode = Dark Mode

# Display -- Night Light
display-night-light = Night Light
display-night-light-toggle = Night Light
display-color-preset = Color Preset
display-status = Status
display-day = Day
display-night = Night
display-default = Default
display-next-transition = Next Transition

# Display -- Output
display-preferred = (Preferred)
display-output-name = Output: { $name }
display-connection = Connection
display-physical-size = Physical Size
display-resolution = Resolution
display-refresh-rate = Refresh Rate
display-scale = Scale
display-rotation = Rotation
display-rotation-normal = Normal
display-rotation-90 = 90°
display-rotation-180 = 180°
display-rotation-270 = 270°
display-flip = Flip
display-flip-subtitle = Mirror display horizontally
display-vrr = Variable Refresh Rate
display-apply = Apply
display-reset = Reset

# Display -- Sub-page navigation
display-dark-mode-settings = Dark Mode Settings
display-night-light-settings = Night Light Settings

# Display -- Accent Colour
display-accent-colour = Accent Colour
display-accent-blue = Blue
display-accent-teal = Teal
display-accent-green = Green
display-accent-yellow = Yellow
display-accent-orange = Orange
display-accent-red = Red
display-accent-pink = Pink
display-accent-purple = Purple
display-accent-slate = Slate

# Display -- Dark Mode Automation
display-dark-mode-automation = Dark Mode Automation
display-latitude = Latitude
display-longitude = Longitude
display-auto-location = Auto-detect location
display-dbus-api = Enable D-Bus API
display-xdg-portal = Enable XDG Portal

# Display -- Night Light Config
nlc-colors = Colors
nlc-night-temp = Night Temperature
nlc-night-temp-sub = Color temperature at night (K)
nlc-night-gamma = Night Gamma
nlc-night-gamma-sub = Gamma correction at night (%)
nlc-day-temp = Day Temperature
nlc-day-temp-sub = Color temperature during day (K)
nlc-day-gamma = Day Gamma
nlc-day-gamma-sub = Gamma correction during day (%)
nlc-static-temp = Static Temperature
nlc-static-temp-sub = Color temperature in static mode (K)
nlc-static-gamma = Static Gamma
nlc-static-gamma-sub = Gamma correction in static mode (%)
nlc-timing = Timing
nlc-transition-mode = Transition Mode
nlc-transition-mode-sub = How to determine day/night timing
nlc-sunrise = Sunrise
nlc-sunset = Sunset
nlc-transition-duration = Transition Duration
nlc-transition-duration-sub = Duration of color transition (minutes)
nlc-location = Location
nlc-latitude = Latitude
nlc-longitude = Longitude
nlc-advanced = Advanced
nlc-backend = Backend
nlc-smoothing = Smoothing
nlc-smoothing-sub = Smooth color transitions
nlc-startup-duration = Startup Duration
nlc-startup-duration-sub = Duration of startup transition (seconds)
nlc-shutdown-duration = Shutdown Duration
nlc-shutdown-duration-sub = Duration of shutdown transition (seconds)
nlc-adaptive-interval = Adaptive Interval
nlc-adaptive-interval-sub = Adaptive update interval (milliseconds)
nlc-update-interval = Update Interval
nlc-update-interval-sub = Regular update interval (seconds)
nlc-calculated-auto = Calculated automatically
nlc-not-used = Not used in this mode

# Keyboard
kb-layouts-title = Keyboard Layouts
kb-layouts-desc = Configure available keyboard layouts for switching. Drag the handle to reorder.
kb-no-layouts = No Keyboard Layouts
kb-no-layouts-desc = Add a layout to start switching between keyboards.
kb-add-layout = Add Layout
kb-mode-external-file = Layouts configured via XKB file: { $path }. Changes require restarting the Niri session.
kb-mode-external-file-no-path = Layouts configured via XKB file. Changes require restarting the Niri session.
kb-mode-error = Configuration error: { $error }. Please check ~/.config/niri/config.kdl
kb-mode-error-no-detail = Configuration error. Please check ~/.config/niri/config.kdl
kb-mode-system-default = Using system defaults. Add a layout to start configuring.
kb-rename-layout = Rename layout
kb-remove-layout = Remove layout
kb-rename-dialog-heading = Rename Layout
kb-rename-cancel = Cancel
kb-rename-confirm = Rename
kb-rename-entry-title = Layout name
kb-add-dialog-heading = Add Keyboard Layout
kb-add-cancel = Cancel
kb-add-confirm = Add
kb-add-search-placeholder = Search layouts...
kb-variant-button = Layout variant
kb-variant-dialog-heading = Select Variant
kb-variant-none = Default (no variant)
kb-variant-search-placeholder = Search variants...
kb-variant-cancel = Cancel
kb-variant-confirm = Select
kb-active-layout = Active Layout

# Weather
weather-current = Current Weather
weather-temperature = Temperature
weather-condition = Condition
weather-location = Location
weather-current-location = Current Location
weather-search-city = Search City
weather-search-results = Search Results
weather-settings = Settings
weather-temp-unit = Temperature Unit
weather-update-interval = Update Interval
weather-celsius = Celsius
weather-fahrenheit = Fahrenheit
weather-interval-5m = 5 minutes
weather-interval-10m = 10 minutes
weather-interval-30m = 30 minutes
weather-interval-1h = 1 hour
weather-no-locations = No locations found
weather-clear = Clear
weather-partly-cloudy = Partly Cloudy
weather-cloudy = Cloudy
weather-fog = Fog
weather-drizzle = Drizzle
weather-rain = Rain
weather-freezing-rain = Freezing Rain
weather-snow = Snow
weather-thunderstorm = Thunderstorm

# Notifications -- DND
notif-dnd = Do Not Disturb

# Notifications -- Active Profile
notif-active-profile = Active Profile
notif-profile = Profile

# Notifications -- Groups
notif-groups = Notification Groups
notif-no-groups = No Notification Groups
notif-no-groups-desc = Groups define which notifications to match using patterns like app name, title, or urgency. Create a group to start filtering.
notif-group-order = Order: { $order }
notif-match-all-and = All match (AND)
notif-match-any-or = Any match (OR)

# Notifications -- Fields
notif-field-app-name = App Name
notif-field-app-id = App ID
notif-field-title = Title
notif-field-body = Body
notif-field-category = Category
notif-field-urgency = Urgency
notif-field-workspace = Workspace

# Notifications -- Operators
notif-op-equals = equals
notif-op-not-equals = not equals
notif-op-contains = contains
notif-op-not-contains = not contains
notif-op-starts-with = starts with
notif-op-not-starts-with = not starts with
notif-op-ends-with = ends with
notif-op-not-ends-with = not ends with
notif-op-matches-regex = matches regex
notif-op-not-matches-regex = not matches regex

# Notifications -- Profiles
notif-profiles = Profiles
notif-no-profiles = No Profiles
notif-no-profiles-desc = Profiles combine groups with rules to control how matched notifications behave. Create groups first, then add them to profiles.
notif-rule-default = Default
notif-rule-on = On
notif-rule-off = Off
notif-rule-hide = Hide
notif-rule-suppress-toast = Suppress Toast
notif-rule-suppress-sound = Suppress Sound
notif-rule-custom-sound = Custom Sound
notif-add-group = Add Group
notif-profile-name = Profile Name
notif-create = Create
notif-cancel = Cancel

# Notifications -- Group Form
notif-group-name = Group Name
notif-priority-order = Priority Order
notif-save = Save
notif-delete = Delete
notif-add-rule = Add Rule
notif-add-subgroup = Add Sub-group
notif-pattern-value = Value

# Sounds -- Defaults
sounds-defaults = Sound Defaults
sounds-enable = Enable notification sounds
sounds-low-urgency = Low urgency
sounds-normal-urgency = Normal urgency
sounds-critical-urgency = Critical urgency
sounds-custom = Custom...
sounds-custom-name = Custom sound name
sounds-preview = Preview sound

# Sounds -- XDG names
sounds-xdg-new-email = New Email
sounds-xdg-new-message = New Message
sounds-xdg-warning = Warning
sounds-xdg-bell = Bell
sounds-xdg-incoming-call = Incoming Call

# Sounds -- Gallery
sounds-gallery = Sound Gallery
sounds-gallery-desc = Custom notification sounds stored in ~/.config/waft/sounds/
sounds-add-file = Add sound file
sounds-remove = Remove sound
sounds-error-heading = Error

# Sounds -- Size
sounds-size-bytes = { $bytes } B
sounds-size-kb = { $size } KB
sounds-size-mb = { $size } MB

# Wallpaper
settings-wallpaper = Wallpaper
wallpaper-service = Service
wallpaper-service-toggle = Wallpaper Service
wallpaper-current = Current Wallpaper
wallpaper-current-path = Wallpaper
wallpaper-none = No wallpaper set
wallpaper-unavailable = awww/swww is not installed or the daemon is not running
wallpaper-browse = Browse…
wallpaper-browse-title = Select Wallpaper Image
wallpaper-image-files = Image files
wallpaper-random = Random
wallpaper-transition = Transition
wallpaper-transition-type = Transition Type
wallpaper-transition-fps = FPS
wallpaper-transition-angle = Angle
wallpaper-transition-angle-sub = Angle in degrees for directional transitions
wallpaper-transition-duration = Duration
wallpaper-transition-duration-sub = Transition duration in seconds
wallpaper-mode = Mode
wallpaper-mode-static = Static
wallpaper-mode-style-tracking = Style Tracking
wallpaper-mode-style-tracking-sub = Follows dark/light mode
wallpaper-mode-day-tracking = Day Tracking
wallpaper-mode-day-tracking-sub = Follows time of day
wallpaper-mode-darkman-unavailable = Dark mode provider unavailable. Install and run darkman to enable style tracking.
wallpaper-current-segment = Current Segment
wallpaper-segment-early-morning = Early Morning (4:30 - 7:30)
wallpaper-segment-morning = Morning (7:30 - 12:00)
wallpaper-segment-afternoon = Afternoon (12:00 - 17:00)
wallpaper-segment-evening = Evening (17:00 - 21:00)
wallpaper-segment-night = Night (21:00 - 1:00)
wallpaper-segment-midnight-oil = Midnight Oil (1:00 - 4:30)
wallpaper-subfolder-hint-style = Expected subfolders: dark/, light/
wallpaper-subfolder-hint-day = Expected subfolders: early-morning/, morning/, afternoon/, evening/, night/, midnight-oil/
wallpaper-config = Configuration
wallpaper-dir = Wallpaper Directory
wallpaper-sync = Synchronize Outputs
wallpaper-sync-sub = Apply the same wallpaper to all monitors
wallpaper-gallery-static = Wallpapers
wallpaper-gallery-dark = Dark Mode
wallpaper-gallery-light = Light Mode
wallpaper-gallery-add = Add wallpaper to this gallery
wallpaper-gallery-empty = No wallpapers in this folder. Click + to add one.
wallpaper-background-color = Background Colour
wallpaper-background-color-sub = Default workspace background when no wallpaper is set
wallpaper-background-color-clear = Clear

# Windows
settings-windows = Windows
windows-prefer-no-csd = Prefer No Client-Side Decorations
windows-prefer-no-csd-sub = Ask applications to omit their decorations so niri can draw focus rings and borders
windows-derive-colors = Derive Colours from GTK Theme
windows-derive-colors-sub = Use the GTK accent colour for focus ring, border, and tab indicator
windows-derive-colors-unavailable = GTK appearance plugin required
windows-focus-ring = Focus Ring
windows-border = Border
windows-shadow = Shadow
windows-tab-indicator = Tab Indicator
windows-gaps = Gaps
windows-struts = Struts
windows-enabled = Enabled
windows-width = Width
windows-active-color = Active Colour
windows-inactive-color = Inactive Colour
windows-urgent-color = Urgent Colour
windows-softness = Softness
windows-spread = Spread
windows-offset-x = Horizontal Offset
windows-offset-y = Vertical Offset
windows-color = Colour
windows-position = Position
windows-position-left = Left
windows-position-right = Right
windows-position-top = Top
windows-position-bottom = Bottom
windows-gap = Gap
windows-corner-radius = Corner Radius
windows-struts-left = Left
windows-struts-right = Right
windows-struts-top = Top
windows-struts-bottom = Bottom
windows-parse-error = Config file could not be parsed — editing disabled
windows-reload-hint = Reload niri config to apply changes

# Notifications -- Recording
notif-recording = Notification Recording
notif-recording-desc = Log all received notifications to a file for debugging. Notifications may contain sensitive content.

# Plugins
plugins-title = Plugins
plugins-no-plugins = No Plugins
plugins-no-plugins-desc = No plugins were discovered by the daemon.

# Startup
settings-startup = Startup
startup-entries = Startup Applications
startup-add = Add Application
startup-no-entries = No startup applications
startup-parse-error = Config file could not be parsed — editing disabled
startup-entry-command = Command
startup-entry-args = Arguments
startup-edit = Edit
startup-delete = Remove
startup-save = Save

# Projects
settings-projects = Projects
projects-list = Project containers
projects-add = Add project
projects-no-entries = No projects
projects-no-entries-desc = Add a project, then open it to switch to its own Niri workspace.
projects-parse-error = Config file cannot be parsed — editing is disabled
projects-name = Name
projects-workspace = Workspace name (defaults to project name)
projects-workspace-help = Open a project to switch to its Niri workspace. If it is missing, Waft creates it and reopens remembered apps with installed launchers.
projects-browser = Browser (command, optional)
projects-env-hint = Environment variables for project processes — one KEY=VALUE pair per line.
projects-open = Open Project
projects-open-failed = Could not open project: { $error }
projects-open-process-failed = The Waft command failed.
projects-edit = Edit
projects-delete = Remove
projects-save = Save

# Services
settings-services = Services
services-title = User Services
services-no-services = No services found
services-no-services-desc = No systemd user services are currently loaded.
services-start = Start
services-stop = Stop
services-enable = Enable
services-disable = Disable

# Keyboard Shortcuts
settings-keyboard-shortcuts = Keyboard Shortcuts
kb-shortcuts-add = Add Shortcut
kb-shortcuts-no-entries = No custom shortcuts
kb-shortcuts-custom = Custom Shortcuts
kb-shortcuts-advanced = Advanced Binds
kb-modifier-mod = Super
kb-modifier-shift = Shift
kb-modifier-ctrl = Ctrl
kb-modifier-alt = Alt
kb-key = Key
kb-action = Action
kb-action-spawn = Run command
kb-allow-when-locked = Allow when locked
kb-hotkey-title = Hotkey overlay title
kb-shortcuts-parse-error = Config file could not be parsed — editing disabled
kb-shortcuts-read-only = Read-only
kb-shortcuts-cat-custom = Application Shortcuts
kb-shortcuts-cat-focus = Focus
kb-shortcuts-cat-window = Window
kb-shortcuts-cat-workspace = Workspace
kb-shortcuts-cat-layout = Layout
kb-shortcuts-cat-session = Session
kb-shortcuts-cat-display = Display
kb-shortcuts-cat-screenshot = Screenshot
kb-shortcuts-cat-other = Other
kb-shortcuts-type-spawn = spawn

# Online Accounts
online-accounts-title = Accounts
online-accounts-no-accounts = No Online Accounts
online-accounts-no-accounts-desc = No GNOME Online Accounts are configured.
online-accounts-status-active = Active
online-accounts-status-credentials-needed = Credentials Needed
online-accounts-status-needs-attention = Needs Attention
online-accounts-service-mail = Mail
online-accounts-service-calendar = Calendar
online-accounts-service-contacts = Contacts
online-accounts-service-chat = Chat
online-accounts-service-files = Files
online-accounts-service-music = Music
online-accounts-service-photos = Photos
online-accounts-service-ticketing = Ticketing
online-accounts-remove-account = Remove Account
online-accounts-remove-confirm-title = Remove Account?
online-accounts-remove-confirm-body = This account and its data will be removed from this device. This cannot be undone.
online-accounts-add-account = Add Account…
online-accounts-add-account-title = Add Account
online-accounts-add-account-cancel = Cancel
online-accounts-goa-not-running = GNOME Online Accounts service is not available.
online-accounts-loading = Loading online accounts…
online-accounts-recovering = Reconnecting to online accounts. Displayed data may be outdated.
online-accounts-unknown = Account availability is unknown with this plugin version.
online-accounts-unsupported = This account service does not support the required operation.
online-accounts-providers-unavailable = Accounts are available, but provider discovery is not ready.
online-accounts-providers-loading = Accounts are available; loading supported providers…
online-accounts-providers-unsupported = Accounts are available, but provider discovery is unsupported. Use system account settings.
online-accounts-open-settings = Open account settings
online-accounts-additional-services = Manage additional services and sign-in problems in account settings.
online-accounts-action-pending = Applying account operation…
online-accounts-action-failed = Account operation could not be confirmed. Current state will be reloaded.
online-accounts-action-timeout = Account operation timed out. Check the current state before trying again.
online-accounts-launch-failed = Account settings could not be opened. Check that GNOME Settings is installed and a graphical session is available.
online-accounts-locked = This account is administrator-locked.
online-accounts-remove-confirm-title = Remove account?
online-accounts-remove-confirm-body = This removes the account from this computer. It does not delete the account at its provider.

# Scheduler
scheduler-title = Scheduled Tasks
scheduler-no-timers = No scheduled tasks
scheduler-no-timers-desc = Add a task to run commands on a schedule
scheduler-add-timer = Add Timer
scheduler-edit-timer = Edit Timer
scheduler-delete-timer = Delete Timer
scheduler-run-now = Run Now
scheduler-enable = Enable
scheduler-disable = Disable
scheduler-last-run = Last run
scheduler-next-run = Next run
scheduler-never = Never
scheduler-tab-schedule = Schedule
scheduler-tab-service = Service
scheduler-calendar = Calendar
scheduler-relative = Relative
scheduler-name = Name
scheduler-description = Description
scheduler-command = Command
scheduler-working-directory = Working Directory
scheduler-on-calendar = Schedule Expression
scheduler-persistent = Catch up missed runs
scheduler-on-boot-sec = Delay after boot (seconds)
scheduler-on-unit-active-sec = Repeat every (seconds)
scheduler-environment = Environment Variables
scheduler-after = After (dependencies)
scheduler-restart = Restart Policy
scheduler-cpu-quota = CPU Quota
scheduler-memory-limit = Memory Limit
scheduler-restart-no = Never
scheduler-restart-on-failure = On Failure
scheduler-restart-always = Always
scheduler-action-failed = Action Failed
scheduler-ok = OK
scheduler-frequency = Frequency
scheduler-freq-minutely = Every minute
scheduler-freq-every-n-minutes = Every N minutes
scheduler-freq-hourly = Every hour
scheduler-freq-daily = Daily
scheduler-freq-weekly = Weekly
scheduler-freq-monthly = Monthly
scheduler-freq-custom = Custom
scheduler-interval-minutes = Interval (minutes)
scheduler-time-of-day = Time of day
scheduler-days-of-week = Days of the week
scheduler-day-of-month = Day of month
scheduler-custom-expression = Schedule expression (advanced)
scheduler-day-mon = Mon
scheduler-day-tue = Tue
scheduler-day-wed = Wed
scheduler-day-thu = Thu
scheduler-day-fri = Fri
scheduler-day-sat = Sat
scheduler-day-sun = Sun

# Airplane mode + tethering (WiFi page), VPN page
wifi-airplane = Airplane Mode
wifi-airplane-hardware = Blocked by a hardware switch
wifi-tethering = Tethering
vpn-none = No VPN connections
vpn-connecting = Connecting…
vpn-disconnecting = Disconnecting…

# VPN page
settings-vpn = VPN
vpn-add = Add
vpn-import = Import VPN…
vpn-netbird-add = Add NetBird…
vpn-netbird-default = Netbird default
vpn-netbird-create = Add Profile
vpn-netbird-name = Profile Name
vpn-netbird-url = Management Server URL
vpn-netbird-switch = Switch to This Profile
vpn-netbird-cancel = Cancel Sign-In
vpn-netbird-action-failed = NetBird Action Failed
vpn-netbird-close = Close
vpn-netbird-remove-confirm = This removes the NetBird profile from this computer. NetBird may also deregister the device, but successful removal does not confirm that the device was deregistered. If this profile is selected, Waft disconnects it if needed and selects the default profile without connecting it.
vpn-import-cancel = Cancel
vpn-config-filter = VPN configuration files
vpn-remove = Delete profile

# VPN detail sub-page
vpn-name = Name
vpn-autoconnect = Autoconnect
vpn-detail-general = General
vpn-detail-wireguard = WireGuard Settings
vpn-detail-wireguard-hint = Applies to the first peer of the tunnel
vpn-address = Address
vpn-address-hint = Tunnel address in CIDR form, e.g. 10.0.0.2/32
vpn-dns = DNS
vpn-dns-hint = DNS servers, whitespace separated
vpn-endpoint = Endpoint
vpn-endpoint-hint = Peer endpoint, host:port
vpn-allowed-ips = Allowed IPs
vpn-allowed-ips-hint = Peer allowed IPs, comma separated
vpn-keepalive = Keepalive
vpn-mtu = MTU
vpn-apply = Apply
vpn-detail-remove = Delete Profile
vpn-detail-remove-confirm-title = Delete VPN profile?
vpn-detail-remove-confirm-body = The profile configuration is removed from NetworkManager. This cannot be undone.

settings-activity = Activity
activity-title = Activity Tracking
activity-description = Opt-in recording of focused windows, idle and lock periods, stored locally for time reports.
activity-enable = Track activity
activity-enable-description = Records which window has focus and when, plus idle and lock periods, into a local database. Nothing is recorded while disabled.
activity-idle-threshold = Idle threshold
activity-idle-threshold-description = Time without input before the session counts as idle.
activity-log-titles = Record window titles
activity-log-titles-description = Window title changes start a new segment. Needed to tell apart tasks within the same app.
activity-retention = Keep data
activity-retention-description = Older records are deleted automatically.
activity-days = days
activity-status-group = Current status
activity-status-current = Current
activity-status-idle = Idle
activity-status-locked = Locked
activity-status-active = Active
activity-status-not-tracking = Not tracking
activity-status-unavailable = Activity daemon not running
activity-today = Active today
activity-work-apps-title = Work apps
activity-work-apps-description = Active time of these apps counts as work. Everything else counts as other.
activity-work-apps-add = Add app (app_id)
activity-work-apps-remove = Remove from work
activity-today-work = Work today

projects-save-failed = Saving failed: { $error }

projects-delete-confirm-title = Remove project?
projects-delete-confirm-body = The “{ $name }” entry (browser, environment, workspace) will be removed from the configuration. Recorded history keeps its rows.
