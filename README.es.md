<p align="center">
  <img src="logo/kit/png/horizontal-1200.png" alt="NotyBot" width="420">
</p>

# NotyBot

[English](README.md) · **Español**

Vigila carpetas (locales o de red) y avisa por Telegram cuando alguien agrega un
archivo nuevo. Corre siempre en segundo plano, pero solo te escribe dentro de un
horario configurable. Además responde a `/screen` con capturas de las ventanas del
Explorador abiertas en esas carpetas.

Es un único `notybot.exe` (Rust, sin instalar nada en la PC de producción).

## Qué hace

- Vigila varias ubicaciones a la vez, con carpetas excluidas por ubicación.
- Avisa solo de lo **nuevo**. Lo que ya existía al registrar una ubicación se toma
  como base y no se avisa.
- Una **carpeta nueva** es una sola novedad: el aviso muestra su nombre, su peso
  total y cuántos archivos tiene dentro, sin listarlos. Un archivo suelto (o uno
  agregado a una carpeta que ya existía) se avisa con su nombre y peso.
- Antes de avisar espera a que el tamaño deje de cambiar entre dos revisiones, para
  no avisar a mitad de una copia.
- Horario por zona horaria fija (desfase UTC configurable; en el ejemplo, UTC-4, lunes a viernes de
  9:00 a 18:00). El script vigila siempre. Lo que llega fuera de horario queda en
  cola y se avisa al abrir la ventana (`queue_outside_hours = true`) o se ignora
  (`false`).
- Funciona con carpetas de red: si la red cae, espera y reintenta sin avisos falsos.
- Una sola instancia a la vez, registro en `notybot.log` (se rota solo a 1 MB).
- Ignora archivos temporales (`~$`, `.tmp`, `.part`, `.crdownload`, `Thumbs.db`...).

## Cómo se ve el aviso

```
🔔 Novedad en tus carpetas

📁 Casos Reales
📦 105,3 MB  ·  📄 27 archivos
📍 Sim Test  ·  🕘 18/12/2026 09:00 AM
```

Con varias novedades acumuladas (por ejemplo lo que llegó antes de las 9:00) se
envían juntas en un mensaje, un bloque por carpeta o archivo.

## Comandos del bot

| Comando | Respuesta |
|---|---|
| `/screen` | Una captura por cada ventana del Explorador abierta en una carpeta vigilada (o dentro de ella), con la ruta como pie. Máximo 6. Si una carpeta vigilada no tiene ventana abierta, la abre unos segundos, la captura y la cierra (necesita sesión de usuario abierta y desbloqueada). |

Solo se obedece al `chat_id` configurado. Los mensajes de cualquier otro chat se
ignoran (queda una línea en el log).

Limitaciones de `/screen`:

- Necesita que haya una sesión de Windows iniciada, porque captura la pantalla del
  usuario. Si el equipo está bloqueado o sin sesión, no hay nada que capturar.
- Una ventana minimizada no se puede capturar. El bot lo avisa y lista las rutas.
- La captura es de **toda la ventana del Explorador**: incluye el panel izquierdo
  (accesos rápidos y otras carpetas) y la barra de direcciones. Si no quieres
  exponerlo, pon `enabled = false` en `[screen]`.
- Si Telegram rechaza la foto (proporciones extremas), la envía como documento.

## Compilar el `.exe`

Requisitos: Rust estable (`rustup`) en la PC donde compilas.

```powershell
cd NotyBot
cargo build --release
```

Resultado: `target\release\notybot.exe`, con el ícono del logo incrustado
(`assets\notybot.ico`, vía `build.rs`). Para incrustarlo hace falta el Windows SDK
(`rc.exe`), que ya trae Visual Studio Build Tools. Si Explorer sigue mostrando el
ícono genérico, es la caché de íconos: copia el exe a otra carpeta o reinicia
Explorer. **El token no interviene al compilar y no
queda dentro del exe.** Se lee al arrancar desde la configuración (ver abajo), así
el mismo exe sirve para cualquier bot y no se filtra si alguien copia el archivo.

## Dónde va el token

El token es el que te dio `@BotFather`. Tiene dos lugares posibles en la PC donde
corre el script, **nunca en el código**:

1. **`config.toml`** junto al exe (lo más simple):
   ```toml
   [telegram]
   token = "123456789:AAxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
   chat_id = 123456789
   ```
2. **Variable de entorno `TELEGRAM_TOKEN`** (tiene prioridad sobre el toml; deja el
   archivo sin secretos):
   ```powershell
   [Environment]::SetEnvironmentVariable('TELEGRAM_TOKEN', '123456789:AAxx...', 'User')
   ```
   Aplica a sesiones nuevas: cierra sesión y vuelve a entrar antes de arrancar la tarea.

`config.toml` está en `.gitignore`: no lo subas al repositorio. Si el token se
filtra, revócalo en `@BotFather` con `/revoke`.

### Sacar el `chat_id`

1. Abre el bot en Telegram, pulsa *Start* y escríbele "hola".
2. Consulta los mensajes recibidos:
   ```powershell
   $t = Read-Host "Token"
   (Invoke-RestMethod "https://api.telegram.org/bot$t/getUpdates").result | ForEach-Object { $_.message.chat }
   ```
3. El campo `id` es tu `chat_id`. En un grupo es un número negativo.

## Configuración

Copia `config.example.toml` a `config.toml` y ajústalo. Está comentado línea por
línea. Lo esencial:

```toml
[schedule]
timezone_offset = "-04:00"          # desfase fijo, sin horario de verano
start = "09:00"
end = "18:00"
days = ["mon", "tue", "wed", "thu", "fri"]
queue_outside_hours = true

[[watch]]
folder = '\\SERVIDOR\compartida\Entrada'   # UNC, no letra de unidad
recursive = true
files = true                                 # false = solo avisa de carpetas nuevas
exclude = ["Temp", "Backup", 'Archivo\Viejo']
```

- **Rutas de red:** usa `\\servidor\recurso`, no `Z:\`. Las unidades mapeadas no
  existen para las tareas programadas. La cuenta con la que corre la tarea debe
  tener acceso (o guarda credenciales con `cmdkey /add:SERVIDOR /user:... /pass:...`).
- **Solo carpetas:** con `files = false` los archivos sueltos no avisan. Con
  `recursive = false` además solo cuentan las carpetas que aparecen directamente
  en la ubicación vigilada.
- **Exclusiones** (carpetas o archivos; no distinguen mayúsculas): un nombre (`"Temp"`, en cualquier
  nivel), una ruta relativa a `folder` (`'Archivo\Viejo'`) o una ruta completa.
- **Varias ubicaciones:** una sección `[[watch]]` por cada una. Al agregar una nueva,
  su contenido actual se toma como base y no se avisa.
- `poll_seconds` (en `[general]`): cada cuántos segundos se revisan las carpetas.
  En red, 30 o más.

## Pantalla de arranque

Al abrir `notybot.exe` en una consola aparece una pantalla retro: el logo en píxeles,
el nombre en bloques (NOTY en crema, BOT en naranja Rust), el título de la ventana
"NotyBot" y el log en color (hora en gris, avisos enviados en naranja, errores en
rojo, advertencias en ámbar). Dura unos 2 segundos.

- `--quiet` la omite. `notybot.vbs` lo usa, porque ahí la consola va oculta.
- Si la variable `NO_COLOR` está definida, o la salida no es una consola, sale texto
  plano.
- El ícono del exe (carpeta, barra de tareas, consola clásica) es el del logo. En
  Windows Terminal el ícono de la pestaña lo decide el perfil de la terminal, no el
  programa: se cambia en Configuración, Perfiles, Ícono.

## Probar

Tests automáticos (horario, exclusiones, detección de carpetas y archivos, formato
del mensaje, comando `/screen`):

```powershell
cargo test
```

Prueba manual:

```powershell
.\notybot.exe --test        # envía "NotyBot conectado" por Telegram y termina
.\notybot.exe               # arranca con config.toml del directorio actual
.\notybot.exe C:\ruta\config.toml
```

El estado vive en `state.json` junto a la config (archivos ya vistos y avisos
pendientes). Borrarlo hace que cada ubicación se tome de nuevo como base.

## Instalar en la PC de producción

1. Copia en una misma carpeta (por ejemplo `C:\NotyBot\`): `notybot.exe`,
   `config.toml`, `deploy\notybot.vbs` y `deploy\instalar_tarea.ps1`.
2. Ejecuta con PowerShell, con el usuario que tiene acceso a las carpetas:
   ```powershell
   cd C:\NotyBot
   .\instalar_tarea.ps1
   Start-ScheduledTask NotyBot
   ```

La tarea **NotyBot** arranca al iniciar sesión, oculta: `notybot.vbs` lanza el exe
sin ventana y espera a que termine, de modo que si el proceso se cae el
Programador de tareas lo reinicia cada minuto. No permite instancias duplicadas.

Comprobar que corre: `Get-ScheduledTask NotyBot | Get-ScheduledTaskInfo`, o mirar
`notybot.log`. Para quitarla: `Unregister-ScheduledTask NotyBot -Confirm:$false`.

Se ejecuta con sesión iniciada (no como servicio) a propósito: así tiene acceso a la
red con las credenciales del usuario y `/screen` puede capturar su pantalla.

## Archivos que genera (junto a `config.toml`)

| Archivo | Para qué |
|---|---|
| `notybot.log` / `notybot.log.old` | Registro de actividad y errores |
| `state.json` | Archivos ya vistos y avisos pendientes |
| `notybot.lock` | Evita dos instancias a la vez |

## Estructura

```
src/main.rs      vigilante, horario, estado, envío a Telegram
src/screen.rs    comando /screen (long polling + captura de ventanas)
deploy/          notybot.vbs e instalar_tarea.ps1
logo/kit/        logo, íconos y variantes
config.example.toml
```

## Solución de problemas

| Síntoma | Causa probable |
|---|---|
| `falta el token` | `token` vacío en `config.toml` y sin `TELEGRAM_TOKEN` |
| No llegan avisos | Fuera de horario (queda en cola), `chat_id` incorrecto o no le escribiste antes al bot |
| `carpeta no accesible` en el log | Red caída o credenciales sin acceso a la ruta UNC |
| `ya hay otra instancia` | Ya hay un `notybot.exe` corriendo; ciérralo o usa `Stop-ScheduledTask NotyBot` |
| `/screen`: "No se pudo abrir ninguna carpeta..." | PC bloqueada o sin sesión |
| Error 409 en el log de `/screen` | Otro programa está leyendo los mensajes del mismo bot (`getUpdates` o un webhook) |

## Licencia

[MIT](LICENSE).

## Logo

Concepto B: una N con un punto de notificación. Paleta Rust.

| Color | HEX | Uso |
|---|---|---|
| Carbón | `#1E1B18` | Letra N, texto, fondo del ícono |
| Naranja Rust | `#F74C00` | Punto de aviso (único acento) |
| Crema | `#F5EFE6` | N sobre fondo oscuro |

El naranja contrasta 3,5:1 sobre blanco, suficiente para formas gráficas pero no
para texto pequeño. No lo uses para texto sobre fondo claro.

Archivos en `logo/kit/`: `notybot-symbol.svg` (maestro), `notybot-symbol-small.svg`
(corte para 16 a 32 px), `notybot-horizontal.svg`, versiones `-reversed` para fondo
oscuro, `mono/` (negro y blanco), `favicon.svg` y `favicon.ico`,
`notybot-app-icon.svg` (capa cuadrada a sangre, sin máscara) y `png/`.

El nombre "NotyBot" está en Noto Sans JP Bold (licencia OFL) convertido a trazados.
Es un logotipo provisional: antes de un uso comercial amplio conviene un lettering
propio y una búsqueda de marca registrada.
