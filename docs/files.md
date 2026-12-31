# Looking into files, and changing them

<kbd>Space</kbd> shows what is in a file, here and on servers. <kbd>Cmd+E</kbd> or <kbd>Ctrl+E</kbd> opens text, pictures and films to
change them in Yonder. <kbd>Cmd+Shift+E</kbd> or <kbd>Ctrl+Shift+E</kbd> opens your other program for them instead.

## What it shows

| | |
|---|---|
| Pictures | JPEG, PNG, WebP, GIF, AVIF, TIFF, SVG and more. On a Mac also HEIC and the raw files of many cameras. Two fingers, or <kbd>Cmd</kbd> or <kbd>Ctrl</kbd> with the wheel, make them larger |
| PDF | all pages. Text can be selected and copied. Asks for the password if it has one |
| Films and sounds | plays them, and starts anywhere you click on the line. MP4, MOV, M4A, MP3 and WAV on a Mac. For all others, such as WebM and MKV, and on Linux, it needs [ffmpeg](#ffmpeg) |
| Tables | `.csv`, `.tsv`, `.xlsx`, `.xls`, `.xlsb`, `.ods`. The size doesn't matter: only the rows in sight are read. Selected cells can be copied |
| Word and PowerPoint | `.docx`, `.pptx`, for a quick look: text, pictures, tables and colours, without the page breaks and animations of the real thing. Charts are only marked. Not the old `.doc` and `.ppt` |
| Code and text | with the colours of your theme |

Tables, Word and PowerPoint files can only be looked at. Files from a server are fetched first if they have to be there as a whole,
larger ones only after you say so.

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
