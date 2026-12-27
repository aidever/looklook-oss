// Produce non-sensitive Office and video files in a dedicated test directory.
// The generator is opt-in so application builds do not pull in file writers.
const fs=require('node:fs');
const path=require('node:path');
const {Document,Packer,Paragraph}=require('docx');
const Presentation=require('pptxgenjs');
const {Workbook}=require('exceljs');
const {PDFDocument}=require('pdf-lib');
const {chromium}=require('playwright-core');
const out=process.argv[2] || path.join(__dirname,'../.tmp/fixtures');
const save=(ext,data)=>fs.writeFileSync(path.join(out,'file.'+ext),data);

async function main(){
  fs.mkdirSync(out,{recursive:true});
  const doc=new Document({sections:[{children:[new Paragraph('DOCX-817')]}]});
  save('docx',await Packer.toBuffer(doc));
  const ppt=new Presentation();
  ppt.addSlide().addText('PPTX-817',{x:1,y:1,w:4,h:1});
  save('pptx',await ppt.write({outputType:'nodebuffer'}));
  const xlsx=new Workbook();
  xlsx.addWorksheet('Data').addRow(['XLSX-817',42]);
  save('xlsx',await xlsx.xlsx.writeBuffer());
  const pdf=await PDFDocument.create();
  pdf.addPage([320,150]).drawText('PDF-817',{x:20,y:70,size:20});
  save('pdf',await pdf.save());
  const browser=await chromium.launch({executablePath:process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH});
  try{
    const p=await browser.newPage();
    const bytes=await p.evaluate(async()=>{
      const c=document.createElement('canvas');
      c.width=480;
      c.height=270;
      const g=c.getContext('2d');
      const stream=c.captureStream(12);
      const media=new MediaRecorder(stream,{mimeType:'video/webm;codecs=vp8'});
      const output=[];
      media.ondataavailable=e=>output.push(e.data);
      const saved=new Promise((resolve,reject)=>{media.onstop=resolve;media.onerror=reject});
      media.start();
      for(let i=0;i<25;i++){
        g.fillStyle='#102b26';g.fillRect(0,0,480,270);
        g.fillStyle='#59e1b4';g.fillRect(38,185,16*i,4);
        g.font='600 36px sans-serif';g.fillStyle='#fff';
        g.fillText('Looklook Next',38,108);
        g.font='18px monospace';g.fillText('VIDEO-817 / '+i,38,151);
        await new Promise(resolve=>setTimeout(resolve,87));
      }
      media.stop();
      await saved;
      stream.getTracks().forEach(t=>t.stop());
      return Array.from(new Uint8Array(await new Blob(output).arrayBuffer()));
    });
    if (bytes.length<512)throw Error('Video recording failed');
    save('webm',Buffer.from(bytes));
    console.log('Created DOCX, PPTX, XLSX, PDF and silent WebM fixtures in',out);
  }finally{await browser.close()}
}
main().catch(e=>{console.error(e);process.exitCode=1});
