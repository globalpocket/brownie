import Foundation
import AVFoundation
import AppKit
import PDFKit
import Vision
import ImageIO
import UniformTypeIdentifiers

enum Failure: Error { case invalid }
let args = CommandLine.arguments
let url = URL(fileURLWithPath:args[2])
func emit(_ d:[String:Any]) throws {
    let data = try JSONSerialization.data(withJSONObject:d)
    FileHandle.standardOutput.write(data + Data([10]))
}
func image(_ cg:CGImage, _ ocr:Bool, _ target:String) throws {
    var text=""
    if ocr {
        let req=VNRecognizeTextRequest()
        req.recognitionLanguages=["ja-JP","en-US"]
        req.recognitionLevel = .accurate
        try VNImageRequestHandler(cgImage:cg).perform([req])
        text=(req.results ?? []).compactMap{$0.topCandidates(1).first?.string}.joined(separator:"\n")
    }
    let out=URL(fileURLWithPath:target) as CFURL
    guard let dest=CGImageDestinationCreateWithURL(out,UTType.jpeg.identifier as CFString,1,nil) else {throw Failure.invalid}
    CGImageDestinationAddImage(dest,cg,[kCGImageDestinationLossyCompressionQuality:0.8] as CFDictionary)
    guard CGImageDestinationFinalize(dest) else {throw Failure.invalid}
    try emit(["text":String(text.prefix(50000))])
}
func main() throws {
    let op=args[1]
    if op=="photo" {
        guard let src=CGImageSourceCreateWithURL(url as CFURL,nil),
              let meta=CGImageSourceCopyPropertiesAtIndex(src,0,nil) as? [CFString:Any],
              let w=meta[kCGImagePropertyPixelWidth] as? Int, let h=meta[kCGImagePropertyPixelHeight] as? Int,
              w>0,h>0,w<=100000000/h,
              let cg=CGImageSourceCreateThumbnailAtIndex(src,0,[kCGImageSourceCreateThumbnailFromImageAlways:true,kCGImageSourceCreateThumbnailWithTransform:true,kCGImageSourceThumbnailMaxPixelSize:Int(args[5])!] as CFDictionary)
        else {throw Failure.invalid}
        try image(cg,args[3]=="1",args[4]);return
    }
    if op=="pdf" {
        guard let doc=PDFDocument(url:url),!doc.isLocked,doc.pageCount>0 else {throw Failure.invalid}
        let i=Int(args[3])!
        if i<0 {try emit(["count":doc.pageCount]);return}
        guard let page=doc.page(at:i) else {throw Failure.invalid}
        let text=page.string ?? ""
        if text.trimmingCharacters(in:.whitespacesAndNewlines).count>40 {
            try emit(["text":String(text.prefix(100000))]);return
        }
        let size=page.bounds(for:.mediaBox).size
        let ratio=1400/max(1,max(size.width,size.height))
        guard let cg=page.thumbnail(of:NSSize(width:size.width*ratio,height:size.height*ratio),for:.mediaBox).cgImage(forProposedRect:nil,context:nil,hints:nil) else {throw Failure.invalid}
        try image(cg,args[4]=="1",args[5]);return
    }
    let asset=AVURLAsset(url:url)
    let audio=asset.tracks(withMediaType:.audio).first
    let video=asset.tracks(withMediaType:.video).first
    if op=="info" {
        guard asset.duration.seconds.isFinite, audio != nil || video != nil else {throw Failure.invalid}
        try emit(["duration":asset.duration.seconds,"audio":audio != nil,"video":video != nil]);return
    }
    let start=Double(args[3])!
    func tm(_ s:Double)->CMTime { CMTime(seconds:s,preferredTimescale:600) }
    if op=="pcm",let track=audio {
        let reader=try AVAssetReader(asset:asset)
        reader.timeRange=CMTimeRange(start:tm(start),duration:tm(Double(args[4])!))
        let output=AVAssetReaderTrackOutput(track:track,outputSettings:[
            AVFormatIDKey:kAudioFormatLinearPCM,AVSampleRateKey:16000,AVNumberOfChannelsKey:1,
            AVLinearPCMBitDepthKey:16,AVLinearPCMIsFloatKey:false,AVLinearPCMIsBigEndianKey:false,
            AVLinearPCMIsNonInterleaved:false])
        reader.add(output)
        guard reader.startReading() else {throw Failure.invalid}
        while let buf=output.copyNextSampleBuffer(),let block=CMSampleBufferGetDataBuffer(buf) {
            let n=CMBlockBufferGetDataLength(block)
            var data=Data(count:n)
            try data.withUnsafeMutableBytes { (p:UnsafeMutableRawBufferPointer) in
                guard CMBlockBufferCopyDataBytes(block,atOffset:0,dataLength:n,destination:p.baseAddress!)==0 else {throw Failure.invalid}
            }
            FileHandle.standardOutput.write(data)
        }
        guard reader.status == .completed else {throw Failure.invalid}
        return
    }
    let gen=AVAssetImageGenerator(asset:asset)
    gen.appliesPreferredTrackTransform=true
    gen.requestedTimeToleranceAfter=tm(0.1)
    gen.requestedTimeToleranceBefore=tm(0.1)
    if op=="changes" {
        gen.maximumSize=CGSize(width:96,height:96)
        var last:[UInt8]=[], times:[Double]=[]
        for s in stride(from:start,to:Double(args[4])!,by:0.5) {
            try autoreleasepool {
                let cg=try gen.copyCGImage(at:tm(s),actualTime:nil)
                var bytes=[UInt8](repeating:0,count:576)
                bytes.withUnsafeMutableBytes { ptr in
                    let ctx=CGContext(data:ptr.baseAddress,width:32,height:18,bitsPerComponent:8,bytesPerRow:32,space:CGColorSpaceCreateDeviceGray(),bitmapInfo:0)!
                    ctx.draw(cg,in:CGRect(x:0,y:0,width:32,height:18))
                }
                if last.count>0 {
                    var sum=0, changed=0
                    for i in bytes.indices {
                        let delta=abs(Int(bytes[i])-Int(last[i]))
                        sum+=delta
                        if delta>42 {changed+=1}
                    }
                    if sum>576*12 || changed>28 {times.append(s)}
                }
                last=bytes
            }
        }
        try emit(["times":times]);return
    }
    if op=="frame" {
        gen.maximumSize=CGSize(width:1152,height:1152)
        try image(gen.copyCGImage(at:tm(start),actualTime:nil),args[4]=="1",args[5]);return
    }
    throw Failure.invalid
}
do { try main() } catch { exit(1) }
