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

// Modified by Ripcord: hybrid GPU selection, level and D3D negotiation,
// synchronous frame delivery and WebRTC's same-encoder software fallback.
#include "h264_encoder_impl.h"

#include <algorithm>
#include <cmath>
#include <cstdlib>
#include <d3d10_1.h>  // ID3D10Multithread; d3d10.h directly breaks SAL ordering
#include <dxgi1_4.h>
#include <limits>
#include <string>
#include <utility>
#include <vector>

#include <common_video/h264/h264_common.h>
#include "common_video/libyuv/include/webrtc_libyuv.h"
#include "mf_common.h"
#include "modules/video_coding/include/video_codec_interface.h"
#include "modules/video_coding/include/video_error_codes.h"
#include "modules/video_coding/utility/simulcast_rate_allocator.h"
#include "rtc_base/checks.h"
#include "rtc_base/logging.h"
#include "system_wrappers/include/metrics.h"
#include "third_party/libyuv/include/libyuv/convert_from.h"

namespace webrtc {

using livekit_ffi::ComPtr;
using livekit_ffi::HResultToString;

namespace {

// Used by histograms. Values of entries should not be changed.
enum H264EncoderImplEvent {
  kH264EncoderEventInit = 0,
  kH264EncoderEventError = 1,
  kH264EncoderEventMax = 16,
};

// Async hardware MFTs post METransformNeedInput almost immediately, but the
// very first request after initialization can lag while the driver spins up.
constexpr int kEventTimeoutMs = 500;

HRESULT SetCodecApiUInt32(ICodecAPI* api, const GUID& guid, UINT32 value) {
  VARIANT v = {};
  v.vt = VT_UI4;
  v.ulVal = value;
  return api->SetValue(&guid, &v);
}

HRESULT SetCodecApiBool(ICodecAPI* api, const GUID& guid, bool value) {
  VARIANT v = {};
  v.vt = VT_BOOL;
  v.boolVal = value ? VARIANT_TRUE : VARIANT_FALSE;
  return api->SetValue(&guid, &v);
}

UINT32 H264ProfileToMFProfile(H264Profile profile) {
  switch (profile) {
    // eAVEncH264VProfile_ConstrainedBase is not understood by every vendor
    // MFT; Base with webrtc's own constraints applied is the interoperable
    // choice (matches what other MF-based WebRTC stacks negotiate).
    case H264Profile::kProfileConstrainedBaseline:
    case H264Profile::kProfileBaseline:
      return eAVEncH264VProfile_Base;
    case H264Profile::kProfileMain:
      return eAVEncH264VProfile_Main;
    case H264Profile::kProfileConstrainedHigh:
    case H264Profile::kProfileHigh:
      return eAVEncH264VProfile_High;
    default:
      return eAVEncH264VProfile_Base;
  }
}

UINT32 H264LevelToMFLevel(H264Level level) {
  switch (level) {
    case H264Level::kLevel1_b:
      return eAVEncH264VLevel1_b;
    case H264Level::kLevel1:
      return eAVEncH264VLevel1;
    case H264Level::kLevel1_1:
      return eAVEncH264VLevel1_1;
    case H264Level::kLevel1_2:
      return eAVEncH264VLevel1_2;
    case H264Level::kLevel1_3:
      return eAVEncH264VLevel1_3;
    case H264Level::kLevel2:
      return eAVEncH264VLevel2;
    case H264Level::kLevel2_1:
      return eAVEncH264VLevel2_1;
    case H264Level::kLevel2_2:
      return eAVEncH264VLevel2_2;
    case H264Level::kLevel3:
      return eAVEncH264VLevel3;
    case H264Level::kLevel3_1:
      return eAVEncH264VLevel3_1;
    case H264Level::kLevel3_2:
      return eAVEncH264VLevel3_2;
    case H264Level::kLevel4:
      return eAVEncH264VLevel4;
    case H264Level::kLevel4_1:
      return eAVEncH264VLevel4_1;
    case H264Level::kLevel4_2:
      return eAVEncH264VLevel4_2;
    case H264Level::kLevel5:
      return eAVEncH264VLevel5;
    case H264Level::kLevel5_1:
      return eAVEncH264VLevel5_1;
    case H264Level::kLevel5_2:
      return eAVEncH264VLevel5_2;
  }
  return eAVEncH264VLevel4;
}

// The lowest level whose limits (H.264 Table A-1) fit the frame size and rate.
// WebRTC negotiates level 3.1 (42e01f) by default, which caps at 720p30, and
// the factory advertises at most 4.2, which caps at 1080p60; 1440p30 needs 5.0.
H264Level MinLevelFor(UINT32 width, UINT32 height, UINT32 fps) {
  struct Limit {
    H264Level level;
    UINT32 max_frame_mbs;
    UINT32 max_mbs_per_second;
  };
  static constexpr Limit kLimits[] = {
      {H264Level::kLevel3_1, 3600, 108000},
      {H264Level::kLevel3_2, 5120, 216000},
      {H264Level::kLevel4, 8192, 245760},
      {H264Level::kLevel4_2, 8704, 522240},
      {H264Level::kLevel5, 22080, 589824},
      {H264Level::kLevel5_1, 36864, 983040},
  };
  const UINT32 frame_mbs = ((width + 15) / 16) * ((height + 15) / 16);
  for (const Limit& limit : kLimits) {
    if (frame_mbs <= limit.max_frame_mbs &&
        frame_mbs * fps <= limit.max_mbs_per_second) {
      return limit.level;
    }
  }
  return H264Level::kLevel5_2;
}

// The DXGI adapter an encoder MFT runs on: by LUID when the MFT reports one,
// otherwise the first adapter from its vendor ("VEN_1002" is AMD).
ComPtr<IDXGIAdapter> FindMftAdapter(IMFActivate* activate) {
  ComPtr<IDXGIAdapter> adapter;
  LUID luid = {};
  UINT32 luid_size = 0;
  if (activate &&
      SUCCEEDED(activate->GetBlob(MFT_ENUM_ADAPTER_LUID,
                                   reinterpret_cast<UINT8*>(&luid),
                                   sizeof(luid), &luid_size)) &&
      luid_size == sizeof(luid)) {
    ComPtr<IDXGIFactory4> factory;
    if (SUCCEEDED(CreateDXGIFactory1(IID_PPV_ARGS(&factory)))) {
      factory->EnumAdapterByLuid(luid, IID_PPV_ARGS(&adapter));
    }
  }
  // MFTEnumEx does not set the LUID, but it does give the vendor
  // ("VEN_1002" for AMD); take the first adapter from that vendor.
  WCHAR* vendor = nullptr;
  UINT32 vendor_len = 0;
  if (!adapter && activate &&
      SUCCEEDED(activate->GetAllocatedString(
          MFT_ENUM_HARDWARE_VENDOR_ID_Attribute, &vendor, &vendor_len))) {
    std::wstring vendor_id(vendor, vendor_len);
    CoTaskMemFree(vendor);
    const size_t at = vendor_id.find(L"VEN_");
    const UINT vendor_value =
        at == std::wstring::npos
            ? 0
            : static_cast<UINT>(std::wcstoul(vendor_id.c_str() + at + 4,
                                             nullptr, 16));
    ComPtr<IDXGIFactory1> factory;
    if (vendor_value && SUCCEEDED(CreateDXGIFactory1(IID_PPV_ARGS(&factory)))) {
      ComPtr<IDXGIAdapter1> candidate;
      for (UINT i = 0;
           SUCCEEDED(factory->EnumAdapters1(i, &candidate));
           ++i) {
        DXGI_ADAPTER_DESC1 desc = {};
        candidate->GetDesc1(&desc);
        if (desc.VendorId == vendor_value) {
          adapter = candidate;
          break;
        }
        candidate.Reset();
      }
    }
  }
  return adapter;
}

// Hybrid machines list the iGPU's encoder first; prefer the GPU with the
// most dedicated memory, which is the discrete card.
SIZE_T MftAdapterMemory(IMFActivate* activate) {
  ComPtr<IDXGIAdapter> adapter = FindMftAdapter(activate);
  DXGI_ADAPTER_DESC desc = {};
  if (!adapter || FAILED(adapter->GetDesc(&desc))) {
    return 0;
  }
  return desc.DedicatedVideoMemory;
}

}  // namespace

MFH264EncoderImpl::MFH264EncoderImpl(const Environment& env,
                                     const SdpVideoFormat& format)
    : env_(env), format_(format) {
  std::optional<H264ProfileLevelId> profile_level_id =
      ParseSdpForH264ProfileLevelId(format.parameters);
  if (profile_level_id.has_value()) {
    profile_ = profile_level_id->profile;
    level_ = profile_level_id->level;
  }
}

MFH264EncoderImpl::~MFH264EncoderImpl() {
  Release();
}

void MFH264EncoderImpl::ReportInit() {
  if (has_reported_init_)
    return;
  RTC_HISTOGRAM_ENUMERATION("WebRTC.Video.H264EncoderImpl.Event",
                            kH264EncoderEventInit, kH264EncoderEventMax);
  has_reported_init_ = true;
}

void MFH264EncoderImpl::ReportError() {
  if (has_reported_error_)
    return;
  RTC_HISTOGRAM_ENUMERATION("WebRTC.Video.H264EncoderImpl.Event",
                            kH264EncoderEventError, kH264EncoderEventMax);
  has_reported_error_ = true;
}

int32_t MFH264EncoderImpl::InitEncode(const VideoCodec* inst,
                                      const VideoEncoder::Settings& settings) {
  if (!inst || inst->codecType != kVideoCodecH264) {
    ReportError();
    return WEBRTC_VIDEO_CODEC_ERR_PARAMETER;
  }
  if (inst->maxFramerate == 0) {
    ReportError();
    return WEBRTC_VIDEO_CODEC_ERR_PARAMETER;
  }
  if (inst->width < 1 || inst->height < 1) {
    ReportError();
    return WEBRTC_VIDEO_CODEC_ERR_PARAMETER;
  }

  int32_t release_ret = Release();
  if (release_ret != WEBRTC_VIDEO_CODEC_OK) {
    ReportError();
    return release_ret;
  }

  codec_ = *inst;

  // Code expects simulcastStream resolutions to be correct, make sure they are
  // filled even when there are no simulcast layers.
  if (codec_.numberOfSimulcastStreams == 0) {
    codec_.simulcastStream[0].width = codec_.width;
    codec_.simulcastStream[0].height = codec_.height;
  }

  // Initialize encoded image. Default buffer size: size of unencoded data.
  const size_t new_capacity =
      CalcBufferSize(VideoType::kI420, codec_.width, codec_.height);
  encoded_image_.SetEncodedData(EncodedImageBuffer::Create(new_capacity));
  encoded_image_._encodedWidth = codec_.width;
  encoded_image_._encodedHeight = codec_.height;
  encoded_image_.set_size(0);

  configuration_.sending = false;
  configuration_.frame_dropping_on = codec_.GetFrameDropEnabled();
  configuration_.key_frame_interval = codec_.H264()->keyFrameInterval;
  configuration_.width = codec_.width;
  configuration_.height = codec_.height;
  configuration_.max_frame_rate = codec_.maxFramerate;
  configuration_.target_bps = codec_.startBitrate * 1000;
  configuration_.max_bps = codec_.maxBitrate * 1000;

  if (!livekit_ffi::EnsureComInitialized() || !livekit_ffi::EnsureMFStarted()) {
    ReportError();
    return WEBRTC_VIDEO_CODEC_ERROR;
  }

  // Try each hardware MFT in turn: on hybrid-GPU machines the first one
  // listed may fail to configure while another works.
  int32_t ret = WEBRTC_VIDEO_CODEC_ERROR;
  for (candidate_skip_ = 0; candidate_skip_ < 8; ++candidate_skip_) {
    use_d3d_manager_ = false;
    ret = CreateTransform();
    if (ret != WEBRTC_VIDEO_CODEC_OK) {
      break;  // No more candidates.
    }
    ret = ConfigureTransform();
    if (ret == WEBRTC_VIDEO_CODEC_OK) {
      break;
    }
    RTC_LOG(LS_WARNING) << "H264 encoder MFT \"" << friendly_name_
                        << "\" failed to configure; trying the next one.";
    Release();
  }
  if (ret != WEBRTC_VIDEO_CODEC_OK) {
    Release();
    ReportError();
    return ret;
  }

  RTC_LOG(LS_INFO) << "MediaFoundation H264 encoder initialized ("
                   << friendly_name_ << "): " << codec_.width << "x"
                   << codec_.height << " @ " << codec_.maxFramerate
                   << "fps, target_bps=" << configuration_.target_bps;

  SimulcastRateAllocator init_allocator(env_, codec_);
  VideoBitrateAllocation allocation =
      init_allocator.Allocate(VideoBitrateAllocationParameters(
          DataRate::KilobitsPerSec(codec_.startBitrate), codec_.maxFramerate));
  SetRates(RateControlParameters(allocation, codec_.maxFramerate));
  ReportInit();
  return WEBRTC_VIDEO_CODEC_OK;
}

int32_t MFH264EncoderImpl::CreateTransform() {
  const auto* mf = livekit_ffi::GetMfFunctions();
  if (!mf) {
    return WEBRTC_VIDEO_CODEC_ERROR;
  }

  MFT_REGISTER_TYPE_INFO input_info = {MFMediaType_Video, MFVideoFormat_NV12};
  MFT_REGISTER_TYPE_INFO output_info = {MFMediaType_Video, MFVideoFormat_H264};

  IMFActivate** activates = nullptr;
  UINT32 count = 0;
  HRESULT hr = mf->mft_enum_ex(
      MFT_CATEGORY_VIDEO_ENCODER,
      MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, &input_info,
      &output_info, &activates, &count);
  if (FAILED(hr) || count == 0) {
    RTC_LOG(LS_ERROR) << "No hardware H264 encoder MFT found: "
                      << HResultToString(hr);
    if (activates) {
      CoTaskMemFree(activates);
    }
    return WEBRTC_VIDEO_CODEC_ERROR;
  }

  std::vector<std::pair<SIZE_T, IMFActivate*>> ranked;
  for (UINT32 i = 0; i < count; ++i) {
    ranked.emplace_back(MftAdapterMemory(activates[i]), activates[i]);
  }
  std::stable_sort(ranked.begin(), ranked.end(),
                   [](const auto& a, const auto& b) { return a.first > b.first; });
  for (UINT32 i = 0; i < count; ++i) {
    activates[i] = ranked[i].second;
  }

  UINT32 skipped_matches = 0;
  for (UINT32 i = 0; i < count; ++i) {
    ComPtr<IMFActivate> candidate_activate = activates[i];
    std::string candidate_name;
    WCHAR* name = nullptr;
    UINT32 name_len = 0;
    if (SUCCEEDED(candidate_activate->GetAllocatedString(
            MFT_FRIENDLY_NAME_Attribute, &name, &name_len))) {
      // Log-only string; lossy narrowing is fine.
      candidate_name.assign(name, name + name_len);
      CoTaskMemFree(name);
    }
    if (skipped_matches < candidate_skip_) {
      ++skipped_matches;
      continue;
    }

    ComPtr<IMFTransform> transform;
    hr = candidate_activate->ActivateObject(IID_PPV_ARGS(&transform));
    if (FAILED(hr)) {
      RTC_LOG(LS_WARNING) << "Failed to activate H264 encoder MFT \""
                          << candidate_name << "\": " << HResultToString(hr);
      continue;
    }

    bool candidate_is_async = false;
    ComPtr<IMFAttributes> attributes;
    if (SUCCEEDED(transform->GetAttributes(&attributes)) && attributes) {
      UINT32 is_async = 0;
      attributes->GetUINT32(MF_TRANSFORM_ASYNC, &is_async);
      candidate_is_async = is_async != 0;
      if (candidate_is_async) {
        hr = attributes->SetUINT32(MF_TRANSFORM_ASYNC_UNLOCK, TRUE);
        if (FAILED(hr)) {
          RTC_LOG(LS_WARNING) << "Failed to unlock async MFT \""
                              << candidate_name
                              << "\": " << HResultToString(hr);
          transform.Reset();
          candidate_activate->ShutdownObject();
          continue;
        }
      }
    }

    ComPtr<IMFMediaEventGenerator> event_generator;
    if (candidate_is_async) {
      hr = transform.As(&event_generator);
      if (FAILED(hr)) {
        RTC_LOG(LS_WARNING) << "Async MFT \"" << candidate_name
                            << "\" without IMFMediaEventGenerator: "
                            << HResultToString(hr);
        transform.Reset();
        candidate_activate->ShutdownObject();
        continue;
      }
    }

    // ICodecAPI is how rate control is configured; refuse encoders without it
    // rather than running with driver-default VBR.
    ComPtr<ICodecAPI> codec_api;
    hr = transform.As(&codec_api);
    if (FAILED(hr)) {
      RTC_LOG(LS_WARNING) << "H264 encoder MFT \"" << candidate_name
                          << "\" does not expose ICodecAPI: "
                          << HResultToString(hr);
      event_generator.Reset();
      transform.Reset();
      candidate_activate->ShutdownObject();
      continue;
    }

    activate_ = std::move(candidate_activate);
    transform_ = std::move(transform);
    event_generator_ = std::move(event_generator);
    codec_api_ = std::move(codec_api);
    is_async_ = candidate_is_async;
    friendly_name_ = std::move(candidate_name);
    break;
  }

  for (UINT32 i = 0; i < count; ++i) {
    activates[i]->Release();
  }
  CoTaskMemFree(activates);

  if (!transform_) {
    RTC_LOG(LS_ERROR) << "No usable hardware H264 encoder MFT activated.";
    return WEBRTC_VIDEO_CODEC_ERROR;
  }

  if (is_async_) {
    // Windows can round Sleep(1) to 15.6 ms for an occluded process. Keep
    // the 1 ms poll local to this encoder, without changing timer resolution.
    poll_timer_ = CreateWaitableTimerExW(nullptr, nullptr,
                                        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                                        TIMER_MODIFY_STATE | SYNCHRONIZE);
    if (!poll_timer_) {
      return WEBRTC_VIDEO_CODEC_ERROR;
    }
  }
  return WEBRTC_VIDEO_CODEC_OK;
}

int32_t MFH264EncoderImpl::ConfigureTransform() {
  const auto* mf = livekit_ffi::GetMfFunctions();
  if (!mf) {
    return WEBRTC_VIDEO_CODEC_ERROR;
  }

  DWORD input_ids[1] = {0};
  DWORD output_ids[1] = {0};
  HRESULT hr = transform_->GetStreamIDs(1, input_ids, 1, output_ids);
  if (hr == E_NOTIMPL) {
    input_ids[0] = 0;
    output_ids[0] = 0;
  } else if (FAILED(hr)) {
    RTC_LOG(LS_ERROR) << "GetStreamIDs failed: " << HResultToString(hr);
    return WEBRTC_VIDEO_CODEC_ERROR;
  }
  input_stream_id_ = input_ids[0];
  output_stream_id_ = output_ids[0];

  const UINT32 fps =
      std::max(1u, static_cast<UINT32>(configuration_.max_frame_rate + 0.5f));

  // Output type first: encoder MFTs require it before the input type.
  ComPtr<IMFMediaType> output_type;
  hr = mf->create_media_type(&output_type);
  if (FAILED(hr)) {
    return WEBRTC_VIDEO_CODEC_ERROR;
  }
  output_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
  output_type->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_H264);
  output_type->SetUINT32(MF_MT_AVG_BITRATE, configuration_.target_bps);
  MFSetAttributeSize(output_type.Get(), MF_MT_FRAME_SIZE, configuration_.width,
                     configuration_.height);
  MFSetAttributeRatio(output_type.Get(), MF_MT_FRAME_RATE, fps, 1);
  output_type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
  output_type->SetUINT32(MF_MT_MPEG2_PROFILE, H264ProfileToMFProfile(profile_));
  const H264Level required =
      MinLevelFor(configuration_.width, configuration_.height, fps);
  if (required > level_) {
    RTC_LOG(LS_INFO) << "Raising H264 level for " << configuration_.width
                     << "x" << configuration_.height << "@" << fps;
    level_ = required;
  }
  output_type->SetUINT32(MF_MT_MPEG2_LEVEL, H264LevelToMFLevel(level_));

  {
    ComPtr<IMFAttributes> transform_attributes;
    UINT32 d3d11_aware = 0;
    if (SUCCEEDED(transform_->GetAttributes(&transform_attributes))) {
      transform_attributes->GetUINT32(MF_SA_D3D11_AWARE, &d3d11_aware);
    }
    // AMD's MFT rejects the output type without a device
    // (MF_E_UNSUPPORTED_D3D_TYPE) and refuses one once a type has been
    // tried, so give D3D11-aware MFTs a device before any type is set.
    use_d3d_manager_ = d3d11_aware != 0;
  }
  if (use_d3d_manager_ && !dxgi_manager_) {
    hr = AttachD3DManager();
    if (FAILED(hr)) {
      RTC_LOG(LS_ERROR) << "Attaching a D3D11 device to \"" << friendly_name_
                        << "\" failed: " << HResultToString(hr);
      return WEBRTC_VIDEO_CODEC_ERROR;
    }
  }
  hr = transform_->SetOutputType(output_stream_id_, output_type.Get(), 0);
  if (FAILED(hr)) {
    // Some drivers reject an explicit level; let the MFT derive it.
    output_type->DeleteItem(MF_MT_MPEG2_LEVEL);
    hr = transform_->SetOutputType(output_stream_id_, output_type.Get(), 0);
  }
  if (FAILED(hr)) {
    RTC_LOG(LS_ERROR) << "SetOutputType failed on \"" << friendly_name_
                      << "\": " << HResultToString(hr);
    return WEBRTC_VIDEO_CODEC_ERROR;
  }

  // Input type: prefer the MFT's own NV12 type so vendor-specific attributes
  // (strides, apertures) are preserved.
  ComPtr<IMFMediaType> input_type;
  for (DWORD i = 0;; i++) {
    ComPtr<IMFMediaType> candidate;
    hr = transform_->GetInputAvailableType(input_stream_id_, i, &candidate);
    if (FAILED(hr)) {
      break;
    }
    GUID subtype = {};
    candidate->GetGUID(MF_MT_SUBTYPE, &subtype);
    if (subtype == MFVideoFormat_NV12) {
      input_type = candidate;
      break;
    }
  }
  if (!input_type) {
    hr = mf->create_media_type(&input_type);
    if (FAILED(hr)) {
      return WEBRTC_VIDEO_CODEC_ERROR;
    }
    input_type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
    input_type->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_NV12);
  }
  MFSetAttributeSize(input_type.Get(), MF_MT_FRAME_SIZE, configuration_.width,
                     configuration_.height);
  MFSetAttributeRatio(input_type.Get(), MF_MT_FRAME_RATE, fps, 1);
  input_type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);

  hr = transform_->SetInputType(input_stream_id_, input_type.Get(), 0);
  if (FAILED(hr)) {
    RTC_LOG(LS_ERROR) << "SetInputType failed: " << HResultToString(hr);
    return WEBRTC_VIDEO_CODEC_ERROR;
  }

  // Rate control: CBR at the target bitrate, low latency, no B-frames (webrtc
  // cannot tolerate them), and an effectively infinite GOP since webrtc
  // requests IDR frames itself.
  hr = SetCodecApiUInt32(codec_api_.Get(), CODECAPI_AVEncCommonRateControlMode,
                         eAVEncCommonRateControlMode_CBR);
  if (FAILED(hr)) {
    RTC_LOG(LS_ERROR) << "Failed to set CBR rate control: "
                      << HResultToString(hr);
    return WEBRTC_VIDEO_CODEC_ERROR;
  }
  hr = SetCodecApiUInt32(codec_api_.Get(), CODECAPI_AVEncCommonMeanBitRate,
                         configuration_.target_bps);
  if (FAILED(hr)) {
    RTC_LOG(LS_ERROR) << "Failed to set mean bitrate: " << HResultToString(hr);
    return WEBRTC_VIDEO_CODEC_ERROR;
  }
  hr = SetCodecApiUInt32(codec_api_.Get(),
                         CODECAPI_AVEncMPVDefaultBPictureCount, 0);
  if (FAILED(hr)) {
    if (profile_ == H264Profile::kProfileConstrainedBaseline ||
        profile_ == H264Profile::kProfileBaseline) {
      // NVIDIA's Windows MFT returns E_INVALIDARG here under Baseline, which
      // has no B-frames anyway.
      RTC_LOG(LS_WARNING)
          << "Encoder MFT rejected B-frame count under Baseline profile: "
          << HResultToString(hr);
    } else {
      RTC_LOG(LS_ERROR) << "Failed to disable B-frames: "
                        << HResultToString(hr);
      return WEBRTC_VIDEO_CODEC_ERROR;
    }
  }
  // Best effort from here on: support varies by vendor/driver.
  if (FAILED(SetCodecApiBool(codec_api_.Get(), CODECAPI_AVLowLatencyMode,
                             true))) {
    RTC_LOG(LS_WARNING) << "Encoder MFT rejected AVLowLatencyMode.";
  }
  if (FAILED(SetCodecApiUInt32(codec_api_.Get(), CODECAPI_AVEncMPVGOPSize,
                               0x7FFFFFFF))) {
    RTC_LOG(LS_WARNING) << "Encoder MFT rejected infinite GOP size.";
  }

  active_bitrate_bps_ = configuration_.target_bps;
  dynamic_bitrate_supported_ = true;
  pending_bitrate_reinit_ = false;

  hr = transform_->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
  if (FAILED(hr)) {
    RTC_LOG(LS_ERROR) << "NOTIFY_BEGIN_STREAMING failed: "
                      << HResultToString(hr);
    return WEBRTC_VIDEO_CODEC_ERROR;
  }
  hr = transform_->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
  if (FAILED(hr)) {
    RTC_LOG(LS_ERROR) << "NOTIFY_START_OF_STREAM failed: "
                      << HResultToString(hr);
    return WEBRTC_VIDEO_CODEC_ERROR;
  }

  CacheSequenceHeader();
  return WEBRTC_VIDEO_CODEC_OK;
}

int32_t MFH264EncoderImpl::ReinitTransform() {
  RTC_LOG(LS_INFO) << "Reinitializing MF H264 encoder (bitrate "
                   << active_bitrate_bps_ << " -> "
                   << configuration_.target_bps << " bps).";
  EncodedImageCallback* callback = encoded_image_callback_;
  int32_t ret = Release();
  if (ret != WEBRTC_VIDEO_CODEC_OK) {
    return ret;
  }
  encoded_image_callback_ = callback;
  ret = CreateTransform();
  if (ret != WEBRTC_VIDEO_CODEC_OK) {
    Release();
    return ret;
  }
  ret = ConfigureTransform();
  if (ret != WEBRTC_VIDEO_CODEC_OK) {
    Release();
    return ret;
  }
  configuration_.key_frame_request = true;
  return WEBRTC_VIDEO_CODEC_OK;
}

HRESULT MFH264EncoderImpl::NegotiateOutputType() {
  for (DWORD i = 0;; i++) {
    ComPtr<IMFMediaType> candidate;
    HRESULT hr =
        transform_->GetOutputAvailableType(output_stream_id_, i, &candidate);
    if (FAILED(hr)) {
      return hr;
    }
    GUID subtype = {};
    candidate->GetGUID(MF_MT_SUBTYPE, &subtype);
    if (subtype != MFVideoFormat_H264) {
      continue;
    }
    hr = transform_->SetOutputType(output_stream_id_, candidate.Get(), 0);
    if (SUCCEEDED(hr)) {
      sequence_header_.clear();
      CacheSequenceHeader();
    }
    return hr;
  }
}

void MFH264EncoderImpl::CacheSequenceHeader() {
  ComPtr<IMFMediaType> current;
  if (FAILED(transform_->GetOutputCurrentType(output_stream_id_, &current))) {
    return;
  }
  UINT8* blob = nullptr;
  UINT32 blob_size = 0;
  if (SUCCEEDED(current->GetAllocatedBlob(MF_MT_MPEG_SEQUENCE_HEADER, &blob,
                                          &blob_size)) &&
      blob_size > 0) {
    sequence_header_.assign(blob, blob + blob_size);
  }
  if (blob) {
    CoTaskMemFree(blob);
  }
}

int32_t MFH264EncoderImpl::RegisterEncodeCompleteCallback(
    EncodedImageCallback* callback) {
  encoded_image_callback_ = callback;
  return WEBRTC_VIDEO_CODEC_OK;
}

HRESULT MFH264EncoderImpl::AttachD3DManager() {
  const auto* mf = livekit_ffi::GetMfFunctions();
  if (!mf || !transform_) {
    return E_FAIL;
  }
  ComPtr<IDXGIAdapter> adapter = FindMftAdapter(activate_.Get());
  if (adapter) {
    DXGI_ADAPTER_DESC desc = {};
    adapter->GetDesc(&desc);
    std::wstring wname(desc.Description);
    RTC_LOG(LS_WARNING) << "MFT adapter: "
                        << std::string(wname.begin(), wname.end());
  } else {
    RTC_LOG(LS_WARNING) << "No adapter found for the MFT; using the default.";
  }
  const D3D_FEATURE_LEVEL feature_levels[] = {
      D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1,
      D3D_FEATURE_LEVEL_10_0};
  HRESULT hr = D3D11CreateDevice(
      adapter.Get(),
      adapter ? D3D_DRIVER_TYPE_UNKNOWN : D3D_DRIVER_TYPE_HARDWARE, nullptr,
      D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
      feature_levels,
      ARRAYSIZE(feature_levels), D3D11_SDK_VERSION, &d3d_device_, nullptr,
      nullptr);
  if (FAILED(hr)) {
    RTC_LOG(LS_WARNING) << "D3D11CreateDevice failed: " << HResultToString(hr);
    return hr;
  }
  ComPtr<ID3D10Multithread> multithread;
  if (SUCCEEDED(d3d_device_.As(&multithread))) {
    multithread->SetMultithreadProtected(TRUE);
  }
  UINT reset_token = 0;
  hr = mf->create_dxgi_device_manager(&reset_token, &dxgi_manager_);
  if (FAILED(hr)) {
    return hr;
  }
  hr = dxgi_manager_->ResetDevice(d3d_device_.Get(), reset_token);
  if (FAILED(hr)) {
    return hr;
  }
  hr = transform_->ProcessMessage(
      MFT_MESSAGE_SET_D3D_MANAGER,
      reinterpret_cast<ULONG_PTR>(dxgi_manager_.Get()));
  if (FAILED(hr)) {
    RTC_LOG(LS_WARNING) << "MFT_MESSAGE_SET_D3D_MANAGER failed: "
                        << HResultToString(hr);
  }
  return hr;
}

int32_t MFH264EncoderImpl::Release() {
  if (transform_) {
    transform_->ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM,
                               input_stream_id_);
    transform_->ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
    transform_->ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
  }
  event_generator_.Reset();
  codec_api_.Reset();
  transform_.Reset();
  if (activate_) {
    activate_->ShutdownObject();
    activate_.Reset();
  }
  dxgi_manager_.Reset();
  d3d_device_.Reset();
  if (poll_timer_) {
    CloseHandle(poll_timer_);
    poll_timer_ = nullptr;
  }
  need_input_credits_ = 0;
  next_sample_time_100ns_ = 0;
  sequence_header_.clear();
  is_async_ = false;
  return WEBRTC_VIDEO_CODEC_OK;
}

HRESULT MFH264EncoderImpl::CreateInputSample(const I420BufferInterface& buffer,
                                             int64_t sample_time_100ns,
                                             int64_t duration_100ns,
                                             IMFSample** sample_out) {
  const auto* mf = livekit_ffi::GetMfFunctions();
  if (!mf) {
    return E_FAIL;
  }

  const int width = buffer.width();
  const int height = buffer.height();

  ComPtr<IMFMediaBuffer> media_buffer;
  HRESULT hr = mf->create_2d_media_buffer(width, height,
                                          MFVideoFormat_NV12.Data1, FALSE,
                                          &media_buffer);
  if (FAILED(hr)) {
    return hr;
  }

  ComPtr<IMF2DBuffer> buffer_2d;
  hr = media_buffer.As(&buffer_2d);
  if (FAILED(hr)) {
    return hr;
  }

  BYTE* scanline0 = nullptr;
  LONG pitch = 0;
  hr = buffer_2d->Lock2D(&scanline0, &pitch);
  if (FAILED(hr)) {
    return hr;
  }
  // NV12 is never bottom-up: Y plane at scanline0, interleaved UV plane
  // directly after it.
  uint8_t* dst_y = scanline0;
  uint8_t* dst_uv = scanline0 + static_cast<size_t>(pitch) * height;
  int ret = libyuv::I420ToNV12(buffer.DataY(), buffer.StrideY(), buffer.DataU(),
                               buffer.StrideU(), buffer.DataV(),
                               buffer.StrideV(), dst_y, pitch, dst_uv, pitch,
                               width, height);
  buffer_2d->Unlock2D();
  if (ret != 0) {
    return E_FAIL;
  }

  DWORD contiguous_length = 0;
  if (SUCCEEDED(buffer_2d->GetContiguousLength(&contiguous_length))) {
    media_buffer->SetCurrentLength(contiguous_length);
  }

  ComPtr<IMFSample> sample;
  hr = mf->create_sample(&sample);
  if (FAILED(hr)) {
    return hr;
  }
  sample->AddBuffer(media_buffer.Get());
  sample->SetSampleTime(sample_time_100ns);
  sample->SetSampleDuration(duration_100ns);

  *sample_out = sample.Detach();
  return S_OK;
}

int32_t MFH264EncoderImpl::PumpEvents(const VideoFrame* frame) {
  const ULONGLONG deadline = GetTickCount64() + kEventTimeoutMs;
  while (GetTickCount64() < deadline) {
    if (!frame && need_input_credits_ > 0) {
      return WEBRTC_VIDEO_CODEC_OK;
    }
    ComPtr<IMFMediaEvent> event;
    HRESULT hr = event_generator_->GetEvent(MF_EVENT_FLAG_NO_WAIT, &event);
    if (hr == MF_E_NO_EVENTS_AVAILABLE) {
      LARGE_INTEGER due;
      due.QuadPart = -10'000;  // Relative, in 100 ns units.
      const ULONGLONG now = GetTickCount64();
      if (now >= deadline ||
          !SetWaitableTimer(poll_timer_, &due, 0, nullptr, nullptr, FALSE) ||
          WaitForSingleObject(poll_timer_, static_cast<DWORD>(deadline - now)) != WAIT_OBJECT_0) {
        return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
      }
      continue;
    }
    if (FAILED(hr)) {
      RTC_LOG(LS_ERROR) << "GetEvent failed: " << HResultToString(hr);
      ReportError();
      return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
    }

    MediaEventType type = MEUnknown;
    HRESULT status = S_OK;
    if (FAILED(event->GetType(&type)) || type == MEError ||
        FAILED(event->GetStatus(&status)) || FAILED(status)) {
      RTC_LOG(LS_ERROR) << "H264 encoder MFT event failed";
      return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
    }
    if (type == METransformNeedInput) {
      need_input_credits_++;
    } else if (type == METransformHaveOutput) {
      if (!frame) {
        return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
      }
      int32_t ret = CollectOneOutput(*frame);
      if (ret != WEBRTC_VIDEO_CODEC_NO_OUTPUT) {
        return ret;
      }
    }
    // Other events (drain complete, markers) need no handling here.
  }
  RTC_LOG(LS_ERROR) << "Timed out waiting for encoder MFT "
                    << (frame ? "output" : "input slot");
  return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
}

int32_t MFH264EncoderImpl::Encode(
    const VideoFrame& input_frame,
    const std::vector<VideoFrameType>* frame_types) {
  if (!transform_) {
    ReportError();
    return WEBRTC_VIDEO_CODEC_UNINITIALIZED;
  }
  if (!encoded_image_callback_) {
    RTC_LOG(LS_WARNING)
        << "InitEncode() has been called, but a callback function "
           "has not been set with RegisterEncodeCompleteCallback()";
    ReportError();
    return WEBRTC_VIDEO_CODEC_UNINITIALIZED;
  }

  if (pending_bitrate_reinit_) {
    int32_t ret = ReinitTransform();
    if (ret != WEBRTC_VIDEO_CODEC_OK) {
      ReportError();
      return WEBRTC_VIDEO_CODEC_FALLBACK_SOFTWARE;
    }
  }

  webrtc::scoped_refptr<I420BufferInterface> frame_buffer =
      input_frame.video_frame_buffer()->ToI420();
  if (!frame_buffer) {
    RTC_LOG(LS_ERROR) << "Failed to convert "
                      << VideoFrameBufferTypeToString(
                             input_frame.video_frame_buffer()->type())
                      << " image to I420. Can't encode frame.";
    return WEBRTC_VIDEO_CODEC_FALLBACK_SOFTWARE;
  }
  RTC_CHECK(frame_buffer->type() == VideoFrameBuffer::Type::kI420);

  if (configuration_.width != frame_buffer->width() ||
      configuration_.height != frame_buffer->height()) {
    RTC_LOG(LS_WARNING) << "Frame size " << frame_buffer->width() << "x"
                        << frame_buffer->height()
                        << " does not match configured encoder size "
                        << configuration_.width << "x"
                        << configuration_.height << "; dropping frame.";
    return WEBRTC_VIDEO_CODEC_NO_OUTPUT;
  }

  if (!configuration_.sending) {
    return WEBRTC_VIDEO_CODEC_NO_OUTPUT;
  }

  if (frame_types != nullptr && !frame_types->empty()) {
    // Skip frame?
    if ((*frame_types)[0] == VideoFrameType::kEmptyFrame) {
      return WEBRTC_VIDEO_CODEC_NO_OUTPUT;
    }
  }

  bool is_keyframe_needed = false;
  if (configuration_.key_frame_request && configuration_.sending) {
    is_keyframe_needed = true;
  }

  bool send_key_frame =
      is_keyframe_needed ||
      (frame_types && !frame_types->empty() &&
       (*frame_types)[0] == VideoFrameType::kVideoFrameKey);
  if (send_key_frame) {
    is_keyframe_needed = true;
    configuration_.key_frame_request = false;
  }

  if (is_async_ && PumpEvents(nullptr) != WEBRTC_VIDEO_CODEC_OK) {
    return WEBRTC_VIDEO_CODEC_FALLBACK_SOFTWARE;
  }

  if (is_keyframe_needed) {
    HRESULT hr = SetCodecApiUInt32(codec_api_.Get(),
                                   CODECAPI_AVEncVideoForceKeyFrame, 1);
    if (FAILED(hr)) {
      RTC_LOG(LS_WARNING) << "ForceKeyFrame rejected: " << HResultToString(hr);
      return WEBRTC_VIDEO_CODEC_FALLBACK_SOFTWARE;
    }
  }

  const int64_t fps =
      std::max<int64_t>(1, static_cast<int64_t>(configuration_.max_frame_rate));
  const int64_t duration_100ns = 10'000'000 / fps;
  const int64_t sample_time_100ns = next_sample_time_100ns_;
  next_sample_time_100ns_ += duration_100ns;

  ComPtr<IMFSample> sample;
  HRESULT hr = CreateInputSample(*frame_buffer, sample_time_100ns,
                                 duration_100ns, &sample);
  if (FAILED(hr)) {
    RTC_LOG(LS_ERROR) << "Failed to create input sample: "
                      << HResultToString(hr);
    ReportError();
    return WEBRTC_VIDEO_CODEC_FALLBACK_SOFTWARE;
  }

  hr = transform_->ProcessInput(input_stream_id_, sample.Get(), 0);
  if (FAILED(hr)) {
    RTC_LOG(LS_ERROR) << "ProcessInput failed: " << HResultToString(hr);
    ReportError();
    return WEBRTC_VIDEO_CODEC_FALLBACK_SOFTWARE;
  }

  // A static screen may never produce another input. Deliver this frame now
  // or have WebRTC replay it through OpenH264 on this same sender.
  if (is_async_) {
    need_input_credits_--;
  }
  int32_t ret = is_async_ ? PumpEvents(&input_frame) : CollectOneOutput(input_frame);
  return ret == WEBRTC_VIDEO_CODEC_OK ? ret : WEBRTC_VIDEO_CODEC_FALLBACK_SOFTWARE;
}

int32_t MFH264EncoderImpl::CollectOneOutput(const VideoFrame& frame) {
  MFT_OUTPUT_STREAM_INFO stream_info = {};
  HRESULT hr = transform_->GetOutputStreamInfo(output_stream_id_, &stream_info);
  if (FAILED(hr)) {
    RTC_LOG(LS_ERROR) << "GetOutputStreamInfo failed: " << HResultToString(hr);
    ReportError();
    return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
  }
  const bool transform_allocates =
      stream_info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES |
                             MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES);

  ComPtr<IMFSample> allocated;
  if (!transform_allocates) {
    const auto* mf = livekit_ffi::GetMfFunctions();
    if (!mf) {
      return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
    }
    hr = mf->create_sample(&allocated);
    if (FAILED(hr)) {
      return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
    }
    ComPtr<IMFMediaBuffer> out_buffer;
    const DWORD size = stream_info.cbSize
                           ? stream_info.cbSize
                           : static_cast<DWORD>(configuration_.width) *
                                 configuration_.height * 3 / 2;
    hr = mf->create_aligned_memory_buffer(
        size, stream_info.cbAlignment > 1 ? stream_info.cbAlignment - 1 : 0,
        &out_buffer);
    if (FAILED(hr)) {
      return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
    }
    allocated->AddBuffer(out_buffer.Get());
  }

  for (int attempt = 0; attempt < 2; attempt++) {
    MFT_OUTPUT_DATA_BUFFER output = {};
    output.dwStreamID = output_stream_id_;
    output.pSample = transform_allocates ? nullptr : allocated.Get();
    DWORD status = 0;
    hr = transform_->ProcessOutput(0, 1, &output, &status);
    if (output.pEvents) {
      output.pEvents->Release();
    }

    if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) {
      return WEBRTC_VIDEO_CODEC_NO_OUTPUT;
    }
    if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
      HRESULT nhr = NegotiateOutputType();
      if (FAILED(nhr)) {
        RTC_LOG(LS_ERROR) << "Output renegotiation failed: "
                          << HResultToString(nhr);
        ReportError();
        return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
      }
      // Async MFTs re-signal METransformHaveOutput after a stream change; an
      // immediate ProcessOutput retry returns E_UNEXPECTED (seen on Intel
      // QSV). Only sync MFTs retry inline.
      if (is_async_) {
        return WEBRTC_VIDEO_CODEC_NO_OUTPUT;
      }
      continue;
    }
    if (FAILED(hr)) {
      RTC_LOG(LS_ERROR) << "ProcessOutput failed: " << HResultToString(hr);
      ReportError();
      return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
    }

    ComPtr<IMFSample> sample;
    if (transform_allocates) {
      sample.Attach(output.pSample);
    } else {
      sample = allocated;
    }
    if (!sample) {
      return WEBRTC_VIDEO_CODEC_NO_OUTPUT;
    }

    ComPtr<IMFMediaBuffer> contiguous;
    hr = sample->ConvertToContiguousBuffer(&contiguous);
    if (FAILED(hr)) {
      return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
    }
    BYTE* data = nullptr;
    DWORD max_length = 0;
    DWORD current_length = 0;
    hr = contiguous->Lock(&data, &max_length, &current_length);
    if (FAILED(hr)) {
      return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
    }
    packet_.assign(data, data + current_length);
    contiguous->Unlock();

    return ProcessEncodedFrame(frame, packet_);
  }

  RTC_LOG(LS_ERROR) << "Encoder output stream change did not settle.";
  ReportError();
  return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
}

int32_t MFH264EncoderImpl::ProcessEncodedFrame(const VideoFrame& frame,
                                               std::vector<uint8_t>& packet) {
  bool is_idr = false;
  bool has_sps = false;
  bool has_slice = false;
  std::vector<H264::NaluIndex> nalu_indices = H264::FindNaluIndices(packet);
  for (const H264::NaluIndex& index : nalu_indices) {
    if (index.payload_size == 0) {
      continue;
    }
    const H264::NaluType nalu_type =
        H264::ParseNaluType(packet[index.payload_start_offset]);
    if (nalu_type == H264::kIdr) {
      is_idr = true;
    } else if (nalu_type == H264::kSlice) {
      has_slice = true;
    } else if (nalu_type == H264::kSps) {
      has_sps = true;
    }
  }
  if (!is_idr && !has_slice) {
    return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
  }

  // Some vendor MFTs do not repeat SPS/PPS on every IDR; the RTP packetizer
  // needs them inline, so prepend the cached sequence header.
  if (is_idr && !has_sps) {
    if (sequence_header_.empty()) {
      CacheSequenceHeader();
    }
    if (!sequence_header_.empty()) {
      packet.insert(packet.begin(), sequence_header_.begin(),
                    sequence_header_.end());
    } else {
      RTC_LOG(LS_WARNING)
          << "IDR frame without SPS/PPS and no cached sequence header.";
      return WEBRTC_VIDEO_CODEC_ENCODER_FAILURE;
    }
  }

  encoded_image_._encodedWidth = configuration_.width;
  encoded_image_._encodedHeight = configuration_.height;
  encoded_image_.SetRtpTimestamp(frame.rtp_timestamp());
  encoded_image_.SetSimulcastIndex(0);
  encoded_image_.ntp_time_ms_ = frame.ntp_time_ms();
  encoded_image_.capture_time_ms_ = frame.render_time_ms();
  encoded_image_.rotation_ = frame.rotation();
  encoded_image_.content_type_ = VideoContentType::UNSPECIFIED;
  encoded_image_.timing_.flags = VideoSendTiming::kInvalid;
  encoded_image_._frameType = is_idr ? VideoFrameType::kVideoFrameKey
                                     : VideoFrameType::kVideoFrameDelta;
  encoded_image_.SetColorSpace(frame.color_space());

  encoded_image_.SetEncodedData(
      EncodedImageBuffer::Create(packet.data(), packet.size()));
  encoded_image_.set_size(packet.size());

  h264_bitstream_parser_.ParseBitstream(encoded_image_);
  encoded_image_.qp_ = h264_bitstream_parser_.GetLastSliceQp().value_or(-1);

  CodecSpecificInfo codec_info;
  codec_info.codecType = kVideoCodecH264;
  codec_info.codecSpecific.H264.packetization_mode =
      H264PacketizationMode::NonInterleaved;

  const auto result =
      encoded_image_callback_->OnEncodedImage(encoded_image_, &codec_info);
  // The frame has already been delivered, so a failed send (for example, a
  // simulcast layer paused by dynacast) must not be reported as an encode
  // error: SimulcastEncoderAdapter would drop an RTP timestamp that its
  // callback has already consumed.
  if (result.error != EncodedImageCallback::Result::OK) {
    RTC_LOG(LS_WARNING) << "OnEncodedImage failed " << result.error;
  }
  return WEBRTC_VIDEO_CODEC_OK;
}

VideoEncoder::EncoderInfo MFH264EncoderImpl::GetEncoderInfo() const {
  EncoderInfo info;
  info.supports_native_handle = false;
  info.implementation_name = friendly_name_.empty()
                                 ? "MediaFoundation H264 Encoder"
                                 : "MediaFoundation H264 Encoder (" +
                                       friendly_name_ + ")";
  info.scaling_settings = VideoEncoder::ScalingSettings::kOff;
  info.is_hardware_accelerated = true;
  info.supports_simulcast = false;
  info.requested_resolution_alignment = 2;
  info.apply_alignment_to_all_simulcast_layers = true;
  info.preferred_pixel_formats = {VideoFrameBuffer::Type::kI420};
  return info;
}

void MFH264EncoderImpl::ApplyBitrate(uint32_t bitrate_bps) {
  if (bitrate_bps == active_bitrate_bps_) {
    return;
  }
  if (dynamic_bitrate_supported_) {
    HRESULT hr = SetCodecApiUInt32(
        codec_api_.Get(), CODECAPI_AVEncCommonMeanBitRate, bitrate_bps);
    if (SUCCEEDED(hr)) {
      active_bitrate_bps_ = bitrate_bps;
      return;
    }
    dynamic_bitrate_supported_ = false;
    RTC_LOG(LS_WARNING)
        << "Encoder MFT rejected runtime bitrate update ("
        << HResultToString(hr)
        << "); falling back to re-init with hysteresis.";
  }
  // Dynamic update unsupported: re-initialize, but only when the target has
  // moved enough to matter — a full re-init costs a keyframe.
  const uint32_t reference = std::max(active_bitrate_bps_, 1u);
  const uint32_t delta = bitrate_bps > active_bitrate_bps_
                             ? bitrate_bps - active_bitrate_bps_
                             : active_bitrate_bps_ - bitrate_bps;
  if (static_cast<uint64_t>(delta) * 5 > reference) {  // > 20% change
    pending_bitrate_reinit_ = true;
  }
}

void MFH264EncoderImpl::SetRates(const RateControlParameters& parameters) {
  if (!transform_) {
    RTC_LOG(LS_WARNING) << "SetRates() while uninitialized.";
    return;
  }

  if (!std::isfinite(parameters.framerate_fps) ||
      parameters.framerate_fps < 1.0) {
    RTC_LOG(LS_WARNING) << "Invalid frame rate: " << parameters.framerate_fps;
    return;
  }

  const uint32_t target_bps = parameters.bitrate.get_sum_bps();
  if (target_bps == 0) {
    configuration_.SetStreamState(false);
    return;
  }

  const uint32_t frame_rate = static_cast<uint32_t>(std::clamp(
      std::round(parameters.framerate_fps), 1.0,
      static_cast<double>(std::numeric_limits<uint32_t>::max())));
  codec_.maxFramerate = frame_rate;
  codec_.maxBitrate = target_bps / 1000;

  configuration_.target_bps = target_bps;
  configuration_.max_frame_rate = static_cast<float>(frame_rate);

  ApplyBitrate(configuration_.target_bps);
  configuration_.SetStreamState(true);
}

void MFH264EncoderImpl::LayerConfig::SetStreamState(bool send_stream) {
  if (send_stream && !sending) {
    // Need a key frame if we have not sent this stream before.
    key_frame_request = true;
  }
  sending = send_stream;
}

}  // namespace webrtc
