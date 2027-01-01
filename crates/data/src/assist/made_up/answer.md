## Why there is no sound

The update at **19:32** replaced `wireplumber` while PipeWire kept running in its *older* version. Since then WirePlumber stops after a few seconds with `GLib-GIO-CRITICAL: signal 'session-state-changed' not found`, so no program gets an output. ~~The headset~~ is not the cause.

| Package | Running | Installed | Since | Needs a new start |
|---|---|---|---|---|
| `pipewire` | 1.4.8 | 1.4.9 | 19:32 | yes |
| `pipewire-pulse` | 1.4.8 | 1.4.9 | 19:32 | yes |
| `wireplumber` | – | 0.5.12 | 19:32 | yes, it stops by itself |

> [!WARNING]
> Programs that play or record now are cut off for a moment. Save a recording that runs **before** you go on.

### What to do

1. Start the three sound programs again:

   ```sh
   systemctl --user restart pipewire pipewire-pulse wireplumber
   ```

2. Look whether they stay up. Each should say `active (running)`:
   - `pipewire.service`, which moves the sound
   - `wireplumber.service`, which decides where it goes
     - and remembers that in `~/.local/state/wireplumber`
3. Play a sound.

```bash
# one line for each program, with the time it started
for unit in pipewire pipewire-pulse wireplumber; do
  printf '%-16s %s\n' "$unit" "$(systemctl --user show "$unit" -p ActiveState,ExecMainStartTimestamp --value | tr '\n' ' ')"
done
pw-play /usr/share/sounds/freedesktop/stereo/bell.oga && echo "played"
```

### If the speakers stay silent

Your own rule in `~/.config/wireplumber` may hold an old name. In the new version it is written like this:

```json
{
  "monitor.alsa.rules": [
    { "matches": [{ "node.name": "~alsa_output.*" }], "actions": { "update-props": { "priority.session": 1200, "node.disabled": false } } }
  ]
}
```

A service that should always come back needs these lines:

```ini
# ~/.config/systemd/user/wireplumber.service.d/restart.conf
[Service]
Restart=on-failure
RestartSec=2
```

This is the difference to what you have now:

```diff
--- a/restart.conf
+++ b/restart.conf
@@ -1,3 +1,3 @@
 [Service]
-Restart=no
+Restart=on-failure
 RestartSec=2
```

> [!TIP]
> The Services page shows both programs under “Yours”. They need no password.

> “Session and policy manager implementations are not part of PipeWire.”
> From the manual of PipeWire

- [x] The versions were compared
- [x] The log was read
- [ ] The sound was heard

More is in the [notes of the release](https://pipewire.example.org/news/0.5.12), in the manual at https://pipewire.example.org/docs and in [this file](file:///etc/pipewire/pipewire.conf). The picture there shows the way of the sound: ![the way of the sound](https://pipewire.example.org/graph.png). In old guides you will see <b>pulseaudio</b>, which isn't used here.

---

Write to me what you hear, and I look further.
