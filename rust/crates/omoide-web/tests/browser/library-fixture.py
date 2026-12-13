"""Synthetic P5-5 library, fixed disposable profile only. Never imports app."""
from pathlib import Path
from datetime import datetime,date
import base64
import json
import sqlite3
import subprocess
import shutil
import sys

repo=Path(__file__).resolve().parents[5]
root=repo/'out/web-smoke/p5-5/appdata/omoide'
db=root/'database/omoide.db'
assert db.is_file() and db.resolve().is_relative_to((repo/'out/web-smoke/p5-5').resolve())
mode=sys.argv[1]

def fixture_dates(mid, today):
    previous_year = today.year-1 if (today.month, today.day)!=(2,29) else today.year-4
    created=f'{previous_year}-{today.month:02}-{today.day:02} 00:{mid//60:02}:{mid%60:02}.000000'
    inserted=f'{today.year}-{today.month:02}-{today.day:02} 00:{(126-mid)//60:02}:{(126-mid)%60:02}.000000'
    return created, inserted

with sqlite3.connect(db) as con:
    if mode=='seed':
        assert con.execute('SELECT count(*) FROM media').fetchone()[0]==0,'Seed an empty library only'
        today=date.today()
        media_root=root/'fixture-media'
        folder=media_root/'Trips & Sea 100%'
        folder.mkdir(parents=True,exist_ok=True)
        (media_root/'Family').mkdir(exist_ok=True)
        ffmpeg=shutil.which('ffmpeg')
        video=media_root/'sample.mp4'
        if ffmpeg:
            subprocess.run([ffmpeg,'-v','error','-f','lavfi','-i','testsrc=size=320x240:rate=12','-t','2','-pix_fmt','yuv420p','-y',str(video)],check=True)
        for mid in range(1,126):
            is_video=mid%5==0
            filename='旅行 & #100%.jpg' if mid==1 else f'Fixture {mid:03}.mp4' if is_video else f'Fixture {mid:03}.jpg'
            if mid==10: filename='Animated & #10.gif'
            path=(folder if mid%2 else media_root/'Family')/filename
            if is_video and mid!=10 and video.exists():shutil.copyfile(video,path)
            elif mid==10:path.write_bytes(base64.b64decode('R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7'))
            thumb=f'0/旅行 & {mid}.svg'
            destination=root/'.omoide/thumbnails'/thumb
            destination.parent.mkdir(parents=True,exist_ok=True)
            hue=mid*37%360
            destination.write_text(f'<svg xmlns="http://www.w3.org/2000/svg" width="600" height="450"><rect width="600" height="450" fill="hsl({hue},45%,38%)"/><circle cx="450" cy="95" r="55" fill="#ffd27a"/><path d="M0 450V330L180 150L390 450M180 450L410 210L600 360V450" fill="hsl({hue},40%,60%)"/><text x="30" y="405" fill="white" font-size="28" font-family="sans-serif">Fixture {mid:03}</text></svg>',encoding='utf-8')
            created,inserted=fixture_dates(mid,today)
            con.execute('''INSERT INTO media(id,path,filename,thumbnail_path,size,duration,width,height,views,inserted_at,created_at,faces_extracted,embeddings_created,ran_auto_tagging,extracted_scenes,is_favorite)
                VALUES(?,?,?,?,?,?,600,450,0,?,?,1,1,1,1,?)''',(mid,str(path),filename,thumb,10000,2.0 if is_video else None,inserted,created,mid in [1,2,3,7]))
            con.execute('INSERT INTO exifdata(media_id,make,model,timestamp) VALUES(?,?,?,?)',(mid,'Canon' if mid%2 else 'Sony','EOS & R' if mid%2 else 'Alpha',created))
        con.execute('INSERT INTO album(id,name,description,created_at,cover_media_id) VALUES(7,?,?,?,1)',('Summer & Sea','Fixture album',datetime.now().isoformat()))
        for mid in [1,2]:con.execute('INSERT INTO albummedialink(album_id,media_id,created_at) VALUES(7,?,?)',(mid,datetime.now().isoformat()))
        (repo/'out/web-smoke/p5-5/fixture.json').write_text(json.dumps({'folder':str(folder),'media_root':str(media_root)}),encoding='utf-8')
    elif mode=='complete-scan':
        con.execute('INSERT OR REPLACE INTO processingtask(id,task_type,status,total,processed,created_at,finished_at) VALUES(?,?,?,1,1,?,?)',('library-fast-scan','scan','completed',datetime.now().isoformat(sep=' ',timespec='microseconds'),datetime.now().isoformat(sep=' ',timespec='microseconds')))
    elif mode=='restore-favorites':
        today=date.today()
        for mid in range(1,126):
            created,inserted=fixture_dates(mid,today)
            con.execute('UPDATE media SET created_at=?,inserted_at=? WHERE id=?',(created,inserted,mid))
            con.execute('UPDATE exifdata SET timestamp=? WHERE media_id=?',(created,mid))
        con.execute('UPDATE media SET is_favorite=(id IN (1,2,3,7))')
        con.execute('DELETE FROM albummedialink WHERE album_id=7')
        for mid in [1,2]:con.execute('INSERT INTO albummedialink(album_id,media_id,created_at) VALUES(7,?,?)',(mid,datetime.now().isoformat(sep=' ',timespec='microseconds')))
        con.execute('DELETE FROM processingtask')
    else:raise ValueError(mode)
print(mode)
