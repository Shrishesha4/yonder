# Looking into files, and changing them

<kbd>Space</kbd> shows what is in a file, here and on servers. <kbd>Cmd+E</kbd> or <kbd>Ctrl+E</kbd> opens text, tables, pictures and
films to change them in Yonder. <kbd>Cmd+Shift+E</kbd> or <kbd>Ctrl+Shift+E</kbd> opens your other program for them instead.

## What it shows

| | |
|---|---|
| Pictures | JPEG, PNG, WebP, GIF, AVIF, TIFF, SVG and more. On a Mac also HEIC and the raw files of many cameras. Two fingers, or <kbd>Cmd</kbd> or <kbd>Ctrl</kbd> with the wheel, make them larger |
| PDF | all pages. Asks for the password if it has one |
| Films and sounds | plays them, and starts anywhere you click on the line. MP4, MOV, M4A, MP3 and WAV on a Mac. For all others, such as WebM and MKV, and on Linux, it needs [ffmpeg](#ffmpeg) |
| Tables | `.csv`, `.tsv`, `.xlsx`, `.xls`, `.xlsb`, `.ods`. The size doesn't matter: only the rows in sight are read. Selected cells can be copied |
| Pages | Markdown, Jupyter notebooks and SVG as they are meant to look, with their pictures. HTML too on a Mac. Elsewhere, only its text, headings, tables and pictures. “Show it as text” is at the top |
| Word and PowerPoint | `.docx`, `.pptx`, for a quick look: text, pictures, tables and colours, without the page breaks and animations of the real thing. Charts are only marked. Not the old `.doc` and `.ppt` |
| Code and text | with the colours of your theme |

Text can be selected with the mouse and copied in all of these: pages, PDFs, Word and PowerPoint files, tables and code. A double
click takes a word, <kbd>Cmd+A</kbd> or <kbd>Ctrl+A</kbd> everything, and the button with two sheets copies all of the text at once.

Excel, Word and PowerPoint files can only be looked at. Files from a server are fetched first if they have to be there as a whole,
larger ones only after you say so.

**Pages can't do anything.** Scripts in them are not run, and nothing is loaded from the internet, so nobody learns that you
looked. Pictures and styles only come from the computer or server that the page is on.

## Views

The button with the lines at the top right, or <kbd>Cmd+Option</kbd> or <kbd>Ctrl+Alt</kbd> with a number:

| | | |
|---|---|---|
| 1 | List | names, dates, kinds and sizes. A click on a heading sorts by it |
| 2 | Grid | pictures, in four sizes: <kbd>Cmd+Option+=</kbd> and <kbd>Cmd+Option+-</kbd>, or <kbd>Ctrl+Alt</kbd> with these |
| 3 | Cards | a small picture with two lines beside it |
| 4 | Names only | as many as fit |
| 5 | Tree | folders open where they are, with <kbd>Right</kbd> and <kbd>Left</kbd> |
| 6 | Columns | the folders above on the left, what is selected on the right |
| 7 | Gallery | one file large, and all of them in a row below it |

Each tab keeps its own, and a saved view remembers it.

## Text and code

The editor is meant for quick changes. It keeps the line ends, the letters (UTF-8, UTF-16, Windows-1252) and the missing last
line end of a file, and opens files up to 64 MB. On a server it saves right there, and asks for more rights if it needs them.

| | Mac | Windows and Linux |
|---|---|---|
| Save | <kbd>Cmd+S</kbd> | <kbd>Ctrl+S</kbd> |
| Find, or `:120` to go to a line | <kbd>Cmd+F</kbd> | <kbd>Ctrl+F</kbd> |
| Find and replace | <kbd>Cmd+Option+F</kbd> | <kbd>Ctrl+H</kbd> |
| Make a comment of the lines, and back | <kbd>Cmd+/</kbd> | <kbd>Ctrl+/</kbd> |
| Move lines in and out | <kbd>Tab</kbd> <kbd>Shift+Tab</kbd> | the same |
| Break long lines, or don't | <kbd>Option+Z</kbd> | <kbd>Alt+Z</kbd> |

If something else changed the file in the meantime, Yonder asks before it saves over that.

Markdown, HTML, SVG and notebooks have what they look like beside their text, and it follows while you write.
<kbd>Cmd+Shift+V</kbd> or <kbd>Ctrl+Shift+V</kbd> gives all of the room to one of the two.

## Tables

`.csv` and `.tsv` open as a table. <kbd>Enter</kbd> or typing changes a cell, <kbd>Tab</kbd> goes on to the next. A right click adds or
removes rows and columns. Yonder finds out by itself what separates the cells, and writes back only the cells you
changed: quotes, line ends and everything else stay as they were. “Show it as text” gives you the usual editor.

## Pictures

Cut, turn, mirror and level a picture, and change its light and colours. Hold the eye to see it as it was. “Save a copy” puts the
new one next to the old one. “Replace the original” asks first, because that can't be undone.

## Films and sounds

Pull the two ends of the line, or press <kbd>I</kbd> and <kbd>O</kbd> while it plays. What is between them becomes a new file. With the
quality “As it is”, nothing is packed again: that takes a moment, loses nothing, and may begin a little earlier than you
said, where the film has a complete picture.

## Convert and compress

<kbd>Cmd+Option+K</kbd> or <kbd>Ctrl+Alt+K</kbd>, for as many files as you like, also on servers. The originals stay as they are.

| | |
|---|---|
| Pictures | to JPEG, PNG, WebP, AVIF, TIFF, BMP, GIF, and HEIC on a Mac |
| Films | to MP4 (H.264 or HEVC), MOV, WebM, MKV, GIF, or only their sound |
| Sounds | to M4A, MP3, WAV |

“At most” is for places that only take small files: give it the megabytes, and Yonder finds the quality that fits. Pictures say
when and where they were taken. Switch “Keep” off if that is nobody's business.

## ffmpeg

On a Mac, most things work without anything else, because the system can do them. [ffmpeg](https://ffmpeg.org), a free program,
adds WebM, MKV, MP3 and WAV, and films that the system doesn't know. On Linux, all films and sounds need it.

    brew install ffmpeg        # Mac
    sudo apt install ffmpeg    # Ubuntu, Debian

Yonder finds it by itself.
