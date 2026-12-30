# Alt Hub

A Windows tool for setting up Logitech G mice and keyboards without G HUB.

When you switch games or apps, Alt Hub switches to the settings you made for that app. The background process uses about 2 MB of memory and almost no CPU.

The settings window is in Japanese only for now.

[日本語](README.md)

![Home screen: the app in front, the profile in use, and the state of each device](docs/images/home.png)

## Features

- **Per-app switching**: switches profiles (sets of settings) to match the app in front.
- **Mice**: writes button assignments and DPI to the mouse itself, after backing up what was there.
- **Macros stored in the mouse**: write a recorded macro into the mouse itself. The mouse sends the input, so it keeps working after Alt Hub quits.
- **Key assignments**: turn a key into another key, a key combination, a macro or an app launch, or turn it off. On keyboards that support it, the assignment goes into the keyboard itself, the same way G HUB does it.
- **G keys**: assign shortcuts, macros or app launches to G keys, with optional long-press or double-press to avoid accidental presses.
- **Macros**: record key presses with their timing and edit them later. Play once, repeat while held, or toggle on and off.
- **Lighting**: fixed color, breathing, color cycle, wave, ripple or off, and colors for individual keys.
- **Magnetic-switch keyboards**: actuation point and Rapid Trigger, for all keys or key by key.
- **Battery**: shows the battery level of wireless devices in the tray or on the desktop.
- **Update check**: when the settings open, checks once a day whether a new version is out and says so at the top. Nothing is downloaded or installed automatically.

| Key assignments | G keys |
| --- | --- |
| ![Key assignments](docs/images/keys.png) | ![G keys](docs/images/gkeys.png) |

Details of each feature are in [docs/features.md](docs/features.md) (Japanese).

## Devices tested

| Device | Tested |
| --- | --- |
| G502 HERO | Writing buttons and DPI |
| G502 X LIGHTSPEED | Battery level, switching onboard profiles, macros stored in the mouse |
| G515 RAPID TKL, Japanese layout | Key assignments in the keyboard, lighting, per-key colors, actuation and Rapid Trigger |
| G813 | G keys, and G keys without an assignment running the keyboard's own setting |
| G512 Carbon | Lighting, per-key colors, F-key mode |

Other Logitech G devices with the same protocol (HID++ 2.0) should work with many features, but the author has not tried them.

## Install

1. Download `Alt-Hub-<version>.zip` from [Releases](https://github.com/sdigo-tech/AltHub/releases) and extract it anywhere.
2. If you use G HUB, quit it (from its tray icon). Alt Hub does not write to devices while G HUB is running.
3. Double-click `install.cmd`.
   - If Windows shows "Windows protected your PC", click "More info" and then "Run anyway". It appears because this personal tool is not signed.

After installing:

- Alt Hub is placed in `.alt-hub\bin` in your user folder.
- It starts when you sign in to Windows (you can turn this off in the settings).
- "Alt Hub" appears in the Start menu, and an icon appears in the tray.

**Requirements**: Windows 11 (64-bit). Windows 10 needs the Microsoft Edge WebView2 Runtime.

## Usage

1. Open the settings from "Alt Hub" in the Start menu or from the tray icon.
2. Under "プロファイル" (Profiles), create a profile and add the apps that use it. It switches automatically when one of them comes to the front.
3. Set key assignments, G keys, lighting and so on in the profile, then press "保存" (Save). The changes apply right away.
4. Under "機器" (Devices), write mouse buttons, DPI and macros to the mouse itself.

To make key assignments reach games that run as administrator, turn on "常駐を管理者として動かす" (Run as administrator) in "全体の設定" (Global settings). For safety, assignments that send a key combination (such as Win+R), macros and one-shot actions reach an app running as administrator only if you add it to "マクロを送ってよい管理者のアプリ" (Administrator apps that may receive macros) on the same screen. Single-key swaps and macros stored in the mouse reach them without this.

## Safety

- Alt Hub backs up before writing. When it writes to a mouse, it saves what was there first, and you can restore it from the "機器" (Devices) screen.
- It does not write while G HUB is running, so the two do not overwrite each other.
- Most settings apply only for now. Lighting, key assignments in the keyboard, actuation points and so on are not saved to the device, and go back when Alt Hub quits.
- You can exclude devices. Alt Hub never writes to or changes the settings of devices listed in `protect.json` in the settings folder; devices listed by USB product ID are not even queried ([details](docs/features.md#安全のための決まり), Japanese).

If something goes wrong, choose "Alt Hub を終了" (Quit Alt Hub) from the tray menu and replug the USB cable to get the original state back.

## Uninstall

Run `uninstall.cmd` in the extracted folder. If you deleted that folder, extract the zip again and run it from there. Your settings and backups stay in the `.alt-hub` folder; delete the folder if you do not need them.

## FAQ

**Can I use it with G HUB?**
You can keep G HUB installed, but Alt Hub does not write to devices while G HUB is running. To use G HUB for a while, choose "Alt Hub を止めて G HUB を使う" (Pause Alt Hub and use G HUB) in the tray menu: Alt Hub lets go of the devices and starts G HUB.

**What happens to the settings I made in G HUB?**
Settings saved in the mouse or keyboard keep working. Only what you change in Alt Hub's profiles is overridden.

**Will games treat it as a cheat tool?**
Key assignments and macros are sent as Windows input. Some games forbid macros and other automated input in their terms. Check the terms of the games you play before using them.

## Build it yourself

```powershell
cargo build --release
.\target\release\ahub.exe install
```

Tests and commands are described in [docs/features.md](docs/features.md) (Japanese).

## References

The facts about how the devices communicate come from these public sources. No code was copied.

- [Solaar](https://github.com/pwr-Solaar/Solaar): HID++ feature numbers and the table of key control IDs (CIDs)
- [libratbag](https://github.com/libratbag/libratbag): layout of onboard profile and macro data
- [hidpp](https://github.com/cvuchener/hidpp): format of macro instructions
- [RigDeck](https://github.com/gabriellaines/rigdeck): settings files of magnetic-switch keyboards
- [logirgb](https://github.com/mevdschee/logirgb): parameter layout of the older lighting feature (ColorLedEffects)
- [OpenRGB](https://gitlab.com/CalcProgrammer1/OpenRGB) and [OpenLogi](https://openlogi.org/): per-key lighting and disabling keys

## Support

Alt Hub is free. If you like it, you can support it on [Ko-fi](https://ko-fi.com/sdigo). Every feature works the same whether you do or not.

## License

[PolyForm Noncommercial License 1.0.0](LICENSE.md). You may use, modify and share it for personal and other noncommercial purposes; copies you share must carry the license and the copyright notice. **Commercial use is not allowed.**

Logitech, Logicool and G HUB are trademarks of Logitech. Alt Hub is an unofficial personal tool and is not affiliated with Logitech.
