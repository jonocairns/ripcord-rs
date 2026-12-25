/*
 * Copyright 2025 LiveKit, Inc.
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

// Modified by Ripcord: hybrid adapter selection and single-frame event pump.
#ifndef WEBRTC_MF_H264_ENCODER_IMPL_H_
#define WEBRTC_MF_H264_ENCODER_IMPL_H_

#include "mf_common.h"

#include <codecapi.h>
#include <d3d11.h>

#include <memory>
#include <optional>
#include <string>
#include <vector>

#include "api/environment/environment.h"
#include "api/video/color_space.h"
#include "api/video/i420_buffer.h"
#include "api/video/video_rotation.h"
#include "api/video_codecs/h264_profile_level_id.h"
#include "api/video_codecs/video_encoder.h"
#include "common_video/h264/h264_bitstream_parser.h"
#include "modules/video_coding/codecs/h264/include/h264.h"

namespace webrtc {

// H264 encoder on top of a hardware Media Foundation transform (MFT). The
// vendor's driver registers the MFT (Intel QuickSync, AMD VCN, NVIDIA NVENC),
// so a single implementation covers all of them with no third-party
// dependencies. Hardware encoder MFTs are asynchronous; Encode() runs a
// bounded, synchronous event pump so no extra threads are introduced.
class MFH264EncoderImpl : public VideoEncoder {
 public:
  struct LayerConfig {
    int simulcast_idx = 0;
    int width = -1;
    int height = -1;
    bool sending = true;
    bool key_frame_request = false;
    float max_frame_rate = 0;
    uint32_t target_bps = 0;
    uint32_t max_bps = 0;
    bool frame_dropping_on = false;
    int key_frame_interval = 0;

    void SetStreamState(bool send_stream);
  };

  MFH264EncoderImpl(const Environment& env, const SdpVideoFormat& format);
  ~MFH264EncoderImpl() override;

  int32_t InitEncode(const VideoCodec* codec_settings,
                     const Settings& settings) override;

  int32_t RegisterEncodeCompleteCallback(
      EncodedImageCallback* callback) override;

  int32_t Release() override;

  int32_t Encode(const VideoFrame& frame,
                 const std::vector<VideoFrameType>* frame_types) override;

  void SetRates(const RateControlParameters& rc_parameters) override;

  EncoderInfo GetEncoderInfo() const override;

 private:
  // Activates the hardware MFT after skipping `candidate_skip_` matching ones.
  int32_t CreateTransform();
  int32_t ConfigureTransform();
  // Gives the MFT a D3D11 device on its own adapter. AMD's encoder MFT
  // rejects its output type with MF_E_UNSUPPORTED_D3D_TYPE without one.
  HRESULT AttachD3DManager();
  int32_t ReinitTransform();
  HRESULT NegotiateOutputType();
  void CacheSequenceHeader();
  HRESULT CreateInputSample(const I420BufferInterface& buffer,
                            int64_t sample_time_100ns,
                            int64_t duration_100ns,
                            IMFSample** sample_out);
  // Wait for an input credit (nullptr) or the output for this frame.
  int32_t PumpEvents(const VideoFrame* frame);
  int32_t CollectOneOutput(const VideoFrame& frame);
  int32_t ProcessEncodedFrame(const VideoFrame& frame, std::vector<uint8_t>& packet);
  void ApplyBitrate(uint32_t bitrate_bps);

  void ReportInit();
  void ReportError();

  const webrtc::Environment& env_;

  livekit_ffi::ComPtr<IMFActivate> activate_;
  livekit_ffi::ComPtr<IMFTransform> transform_;
  livekit_ffi::ComPtr<ICodecAPI> codec_api_;
  livekit_ffi::ComPtr<IMFMediaEventGenerator> event_generator_;
  HANDLE poll_timer_ = nullptr;
  bool is_async_ = false;
  DWORD input_stream_id_ = 0;
  DWORD output_stream_id_ = 0;
  int need_input_credits_ = 0;
  int64_t next_sample_time_100ns_ = 0;
  std::vector<uint8_t> sequence_header_;
  std::vector<uint8_t> packet_;
  std::string friendly_name_;
  UINT32 candidate_skip_ = 0;
  bool use_d3d_manager_ = false;
  livekit_ffi::ComPtr<ID3D11Device> d3d_device_;
  livekit_ffi::ComPtr<IMFDXGIDeviceManager> dxgi_manager_;

  uint32_t active_bitrate_bps_ = 0;
  bool dynamic_bitrate_supported_ = true;
  bool pending_bitrate_reinit_ = false;

  EncodedImageCallback* encoded_image_callback_ = nullptr;
  LayerConfig configuration_;
  EncodedImage encoded_image_;
  VideoCodec codec_;
  bool has_reported_init_ = false;
  bool has_reported_error_ = false;
  webrtc::H264BitstreamParser h264_bitstream_parser_;
  const SdpVideoFormat format_;
  H264Profile profile_ = H264Profile::kProfileConstrainedBaseline;
  H264Level level_ = H264Level::kLevel3_1;
};

}  // namespace webrtc

#endif  // WEBRTC_MF_H264_ENCODER_IMPL_H_
