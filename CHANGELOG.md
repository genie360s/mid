# What's new in mid

One section per version, newest first, written for the people who use mid. The app shows these
under *What's new*, and each GitHub release uses its section as its notes.

## 0.1.7

**Fixed**
- A large download from a server that allows fewer connections than mid opens no longer stops at 99% with "status 429". The connections the server refuses step aside and the others finish the file.
- A connection that keeps dropping hands its part of the file to the others instead of leaving the download unfinished.

## 0.1.6

**Cyan is back**
- mid's first colour, Cyan, joins Macheo, Jacaranda and Waridi in *Options → Colour*.

**No icon in the menu bar, if you prefer**
- *Options → Show mid's icon in the menu bar* (by the clock on Windows and Linux) can be switched off. On macOS mid then keeps running from the Dock when you close its window.

**Faster video downloads**
- On macOS and Windows, mid now installs the quicker-starting build of the video tool. A 360p YouTube video that took 21 s now takes 10 s. Press *Update* under *Options → Video sites* once to switch.
- Adding a video in *Add URL* no longer looks it up twice.

**Faster everywhere**
- A download page is read once, not twice, and the first connection of a download reuses the one that checked the address.
- Files are written in larger pieces, which costs less of your computer's time.

**Fixed**
- Two downloads arriving while mid was closed could leave a second background copy of mid running, which made `mid shutdown` seem not to work.
- A download that mid was slow to accept could be added twice.
- If the browser could not read the extension's settings, a download could stay stuck in the browser.
- On Linux (AppImage), the browser connection pointed at a temporary folder that disappears when mid quits.
- *Show extension folder* now works on macOS and Linux too.
- On macOS, the background copy of mid could fail to take over from the app now and then.

## 0.1.5

**Finished downloads get your attention**
- A notification with *Open file* and *Show in folder* (buttons on Windows), a sound, a flashing taskbar button, or the mid window coming to the front. Use any mix; choose in Options and press *Try it*.
- Four sounds to pick from: Kalimba, Marimba, Ngoma and Bell. Or none.
- Progress on mid's taskbar button.

**The browser steps aside**
- When mid takes a download, the browser no longer asks where to save it or starts its own copy.

**You always know where a file is**
- Every download shows the folder it is going to, before it finishes.
- *Open* and *Show in folder* on each finished download.
- Change the folder for all downloads at the top of the list, or for one in *Add URL*, with *Browse…*.

**You decide what mid takes from the browser**
- Smart, every download, or only the file types you list.
- In the extension's popup, *Always take .xyz* teaches mid a new type in one click.

**Always ready**
- mid starts with Windows and stays by the clock when you close its window. Both can be switched off, and on macOS and Linux switched on, in Options.
- mid tells you when a new version is out, and what is in it.

**Fixed**
- Buttons in the list, the toolbar and the sidebar could ignore a click while something was downloading.

## 0.1.4

- YouTube downloads resume after the site cuts them off.
- A new Sankofa icon, and three colours to choose from in Options: Macheo, Jacaranda and Waridi.
