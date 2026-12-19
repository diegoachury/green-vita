// Export the supplied paths with Chromium's SVG rasterizer. Node 22+, no npm install.
// Only run when rebuilding the assets. Normal Vita builds use the committed PNGs.
import {execFileSync} from 'node:child_process'
import {mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs'
import {tmpdir} from 'node:os'
import {join} from 'node:path'
import {fileURLToPath, pathToFileURL} from 'node:url'
import {crc32, deflateSync} from 'node:zlib'
import assert from 'node:assert/strict'

process.chdir(fileURLToPath(new URL('..', import.meta.url)))
const base = 'assets/brand/logo-xbox-51'
function paths(file) {
  const svg = readFileSync(file, 'utf8')
  assert(svg.includes('fill="#76F242"'))
  return [...svg.matchAll(/<path id="[^"]+" d="([^"]+)"/g)].map(m => m[1])
}
const mark = paths(base + '-transparente.svg')
assert.equal(mark.length, 3)
assert.deepEqual(mark, paths(base + '.svg'))
const area = 'static/sce_sys/livearea/contents/'
const sizes = [
  ['static/sce_sys/icon0.png', 128, 128, 90],
  [area + 'startup.png', 280, 158, 118],
  [area + 'bg0.png', 840, 500, 0],
  ['assets/greenvita-51.png', 88, 72, 84, true],
]

// Run in a local, blank browser document. Export coverage separately from colour.
function raster(paths, jobs) {
  const result = []
  for (const [,w,h,width] of jobs) {
    const c = document.createElement('canvas')
    c.width = w
    c.height = h
    const ctx = c.getContext('2d')
    // LiveArea draws Iniciar over the bottom 40 px of the 280 x 158 gate.
    ctx.translate(w/2, w === 280 ? 59 : h/2)
    if (width) {
      ctx.scale(width/410.7, width/410.7)
      ctx.translate(-250.85, -218.75)
      for (const path of paths) ctx.fill(new Path2D(path))
    } else {
      // Quiet, oversized X silhouette behind the system's launch button.
      ctx.scale(8,8)
      ctx.translate(-319.1,-269)
      ctx.fill(new Path2D(paths[2]))
    }
    const rgba = ctx.getImageData(0,0,w,h).data
    let row = ''
    for (let i=3; i<rgba.length; i+=4) row += String.fromCharCode(rgba[i])
    result.push(btoa(row))
  }
  document.body.textContent = result.join(':')
}
function u32(i) {
  const b = Buffer.alloc(4)
  b.writeUInt32BE(i)
  return b
}
function chunk(id, data) {
  const bytes = Buffer.concat([Buffer.from(id),data])
  return Buffer.concat([u32(data.length), bytes, u32(crc32(bytes))])
}
function exportPng([file,w,h,width,alpha], coverage) {
  assert.equal(coverage.length,w*h)
  const palette = Buffer.alloc(768)
  const fg = width ? [118,242,66] : [16,39,25]
  const bg = width ? [0,0,0] : [5,12,9]
  for (let i=0;i<256;i++) {
    for (let j=0;j<3;j++) palette[3*i+j] = alpha ? fg[j] : Math.round(bg[j]+(fg[j]-bg[j])*i/255)
  }
  const rows = Buffer.alloc((w+1)*h)
  for (let y=0;y<h;y++) coverage.copy(rows,y*(w+1)+1,y*w,(y+1)*w)
  const png = Buffer.concat([
    Buffer.from('89504e470d0a1a0a','hex'),
    chunk('IHDR',Buffer.concat([u32(w),u32(h),Buffer.from([8,3,0,0,0])])),
    chunk('PLTE',palette),
    ...(alpha ? [chunk('tRNS',Buffer.from(Array.from({length:256},(_,i)=>i)))] : []),
    chunk('IDAT',deflateSync(rows,{level:9})),chunk('IEND',Buffer.alloc(0))
  ])
  writeFileSync(file,png)
  console.log(file,w,h,png.length)
}
const chrome = process.env.CHROME || (process.platform === 'darwin'
  ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' : 'chromium')
const temp = mkdtempSync(join(tmpdir(),'gv51-'))
try {
  const page = join(temp,'export.html')
  writeFileSync(page, '<body><script>('+raster+')('+JSON.stringify(mark)+','+JSON.stringify(sizes)+')</script>')
  const dom = execFileSync(chrome,['--headless','--disable-gpu','--no-first-run','--disable-background-networking',
    '--user-data-dir='+join(temp,'profile'),'--dump-dom',pathToFileURL(page).href],
    {encoding:'utf8', timeout:30000, maxBuffer:2000000,stdio:['ignore','pipe','pipe']})
  const output = dom.match(/<body>([a-zA-Z0-9+/=:]+)<\/body>/)[1].split(':')
  sizes.forEach((job,i)=>exportPng(job,Buffer.from(output[i],'base64')))
} finally {
  rmSync(temp,{recursive:true,force:true,maxRetries:3})
}
