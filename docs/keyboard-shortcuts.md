# Keyboard shortcuts

**Edit → Settings → Shortcuts** shows the bindings for the current platform.
Select **+** to add another shortcut to an action. Select the pencil beside one
shortcut to edit it. Select **×** beside an alternative to remove it. When recording,
Escape cancels and Backspace or Delete clears the shortcut. The reset arrow restores all defaults for the
action. **Help → Shortcuts list** opens the same settings page.

Conflicting keyboard shortcuts are marked before you save. While Settings or the
standalone shortcut editor is open, application shortcuts are suspended. Tab moves
focus. OK saves edits and Cancel discards them.

**Mouse shortcuts** uses LMB, RMB and MMB for the left, right and middle mouse buttons.
Hold the keys you want, then press the button. A combination can have up to three
inputs, including modifiers and the button. For example, record Shift+S+LMB by holding
Shift and S and pressing the left button. To use it, hold the same combination while
moving the pointer. You can also record a mouse button on a command, such as Shift+LMB.
A plain left click cancels command recording and activates the control you clicked.
The left button alone stays available for mouse gestures such as painting.
Other combinations take effect in the viewport and leave the remaining alternatives intact.
Menus and controls outside the viewport keep their normal buttons.

**Modifiers shortcuts** changes which keys you hold for the stencil, clone source,
bypassing a stencil, resuming a stroke and picking a layer. Default stencil actions
follow the **Transform stencil** key. Assigning a custom button combination to one
action makes it independent. **Reference** lists wheel controls. Unavailable tools
have a disabled pencil beside related actions.

## Default coverage

Actions without a documented key start unbound. Existing user assignments still apply.
The checklist uses [Adobe’s painting application shortcuts](https://experienceleague.adobe.com/en/docs/substance-3d-painter/using/interface/settings/shortcuts).
**Mod** means Ctrl on Windows and Linux or Command on Mac. **Alt** means Option
on Mac. Use Fn if the keyboard sends media keys instead of function keys.

| Where | Keys | Result |
| --- | --- | --- |
| Window | Tab, Mod+Z, Mod+Y | Hide panels, undo, redo |
| Window | Mod+N, Mod+O, Mod+S | Create, open, save |
| Desktop | Ctrl+F4 on Windows and Linux or Command+W on Mac | Close the project. Unsaved work still prompts |
| Desktop | Alt+F4 on Windows and Linux, Command+Q on Mac | Request quit through the window manager or application |
| Modes | F8, F9, F10 | Bake, paint, render. Mod+Shift+B also opens baking |
| Painting | 1, 2, 3, 4, 5 | Brush, eraser, projection, polygon fill, smudge |
| Clone | 6, Mod+6 | Clone with a relative offset or start each stroke at the source |
| Projection | Q | Show or hide projection handles |
| Warp | +, −, T | Increase or decrease handle size, switch between object and world coordinates |
| Warp | W, E, R, Shift+W | Move, rotate, resize, place on the surface |
| Painting | P, X, [ and ] | Pick material, invert the brush mask value, decrease or increase brush size |
| Painting | L, D | Toggle symmetry or lazy mouse. Symmetry keeps the chosen axes |
| Quick mask | U, Y, I | Start or exit editing, disable and clear, invert |
| View | F1, F2, F3, F4 | Split, 3D, 2D, swap |
| Camera | F5, F6, F | Perspective, orthographic, frame |
| Display | C, Shift+C, M, B, Shift+B | Next or previous channel, material, next or previous mesh map |
| Texture sets | Alt+Q | Show just the active set, then show all |
| Export | Mod+Shift+E | Open texture export |
| Layers | Mod+C, Mod+X, Mod+V, Delete, Mod+D, Mod+G | Copy, cut, paste, remove, duplicate, group |

## Pointer checks

- Paint with the left button. Shift draws a line and physical Ctrl+Shift constrains
  its direction. Alt+left orbits. Use Alt+Shift+left for snapped rotation
  on Windows and Linux or Command+Shift+left on Mac.
- Pan with Mod+Alt+left. Middle drag zooms on Mac. On Windows and Linux,
  Alt+middle pans and Alt+right zooms. The wheel zooms on all platforms.
  Shift+right rotates the environment. Mod+Alt+right picks a texture set under the
  cursor. Ctrl+middle click sets focus distance on Windows and Linux. On Mac
  the focus shortcut starts unassigned. Right click opens tool properties.
- Drag Mod+right for size and hardness, Mod+left for flow and angle. V+click picks
  a clone source. With a stencil active, hold S and drag left to rotate, Shift+S to
  snap rotation or right to scale. On Windows and Linux, S+middle moves the stencil.
- Hold A as you start a stroke to continue from the last endpoint. Hold N when
  starting a brush stroke to bypass its stencil for that stroke. Projection still
  requires its source image.
- In the layer stack, Alt+click a mask to view it and Shift+click to toggle it.

## Features without a matching action

- Vertex grid editing (Shift+V), a computation pause (Shift+Escape), animation
  playback (Space) and temporarily hiding excluded geometry (Alt+H) are unavailable.
  Transform modes and sizes apply to selected warp projections.
- There are no particle variants of the paint, eraser or projection tools. Mod+1,
  Mod+2 and Mod+3 stay unbound.
- The layer clipboard supports whole layers. It cannot transfer just the paint
  and effects into an existing layer. Ctrl+Shift+C/V on Windows and Linux and
  Command+Option+C/V on Mac stay free. There is no distinct Ctrl+drop material mode.
