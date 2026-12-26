# Background image

A picture of yours behind the text of the terminals.

- **For all sessions**: Settings > Terminal > **Background image** > **Choose…**
- **For one session**: Edit session > Terminal > **Background image**. **As in Settings** is the normal state, **None** keeps
  this session plain, **Own image** gives it a picture of its own. It belongs to the session, so it is there in every tab,
  split pane and window of that session, also after a restart.

**Size**: **Fill** covers the pane and cuts what doesn't fit, **Fit** shows the whole picture, **Tile** repeats it. The picture
keeps its shape when you resize the window. In a split every pane has its own copy, fitted to that pane.

**Strength**: even **Strong** is held back so far that the text stays readable on any picture.

There is no picture behind production sessions, on a background tinted by the environment or by a color of the session, and in
high contrast: a picture must not make a production terminal look like any other. RDP and VNC tabs don't have one.

PNG, JPEG, GIF (its first picture), WebP and BMP, up to 16 MB and 40 megapixels. MyXterm saves only the path: if you move or
delete the file, the terminal is plain again. A session's own image must be a file on this computer, not on a network share. An
import or sync never brings one in. At most nine different pictures are shown at the same time.
