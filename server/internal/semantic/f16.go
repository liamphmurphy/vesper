package semantic

import (
	"encoding/binary"
	"math"
)

// f16Table maps every 16-bit IEEE 754 binary16 bit pattern to its float32 value
// so vector scans avoid bit-twiddling inside the inner dot-product loop.
var f16Table [65536]float32

func init() {
	for i := range f16Table {
		f16Table[i] = decodeFloat16(uint16(i))
	}
}

// Float32ToFloat16 converts a float32 to IEEE 754 binary16 (round-to-nearest-even).
func Float32ToFloat16(f float32) uint16 {
	bits := math.Float32bits(f)
	sign := uint16((bits >> 16) & 0x8000)
	exp := int((bits >> 23) & 0xff)
	frac := bits & 0x7fffff

	if exp == 0xff {
		// Inf or NaN.
		if frac != 0 {
			return sign | 0x7e00
		}
		return sign | 0x7c00
	}

	exp16 := exp - 127 + 15
	if exp16 >= 0x1f {
		// Overflow -> saturate to max finite float16 (65504) instead of Inf for unit vectors.
		return sign | 0x7bff
	}
	if exp16 <= 0 {
		if exp16 < -10 {
			return sign
		}
		// Subnormal.
		mant := (frac | 0x800000) >> uint(1-exp16)
		// Round to nearest even.
		if (mant&0x1000) != 0 && ((mant & 0x2fff) != 0) {
			mant += 0x2000
		}
		return sign | uint16(mant>>13)
	}

	mant := frac
	if (mant&0x1000) != 0 && ((mant & 0x2fff) != 0) {
		mant += 0x2000
		if (mant & 0x800000) != 0 {
			mant = 0
			exp16++
			if exp16 >= 0x1f {
				return sign | 0x7bff
			}
		}
	}
	return sign | uint16(exp16<<10) | uint16(mant>>13)
}

// Float16ToFloat32 converts an IEEE 754 binary16 pattern to float32 via the lookup table.
func Float16ToFloat32(h uint16) float32 {
	return f16Table[h]
}

func decodeFloat16(h uint16) float32 {
	sign := uint32(h>>15) << 31
	exp := uint32((h >> 10) & 0x1f)
	frac := uint32(h & 0x3ff)
	switch exp {
	case 0:
		if frac == 0 {
			return math.Float32frombits(sign)
		}
		// Subnormal float16 -> normalize to float32.
		e := int32(-14)
		for (frac & 0x400) == 0 {
			frac <<= 1
			e--
		}
		frac &= 0x3ff
		return math.Float32frombits(sign | uint32(e+127)<<23 | (frac << 13))
	case 0x1f:
		if frac == 0 {
			return math.Float32frombits(sign | 0x7f800000)
		}
		return math.Float32frombits(sign | 0x7fc00000 | (frac << 13))
	default:
		return math.Float32frombits(sign | ((exp + 112) << 23) | (frac << 13))
	}
}

// Normalize returns an L2-normalized copy of v (or a zero vector if norm is 0).
func Normalize(v []float32) []float32 {
	out := make([]float32, len(v))
	var sum float64
	for _, x := range v {
		sum += float64(x) * float64(x)
	}
	if sum <= 0 {
		return out
	}
	inv := float32(1.0 / math.Sqrt(sum))
	for i, x := range v {
		out[i] = x * inv
	}
	return out
}

// EncodeVector L2-normalizes v and packs it as little-endian float16 bytes (2 bytes per dimension).
func EncodeVector(v []float32) []byte {
	norm := Normalize(v)
	buf := make([]byte, len(norm)*2)
	for i, x := range norm {
		binary.LittleEndian.PutUint16(buf[i*2:], Float32ToFloat16(x))
	}
	return buf
}

// DecodeVector unpacks a little-endian float16 byte slice back into float32 values.
func DecodeVector(buf []byte) []float32 {
	n := len(buf) / 2
	out := make([]float32, n)
	for i := 0; i < n; i++ {
		out[i] = f16Table[binary.LittleEndian.Uint16(buf[i*2:])]
	}
	return out
}

// DotF16 computes the dot product (cosine similarity for normalized vectors)
// between a normalized float32 query vector and a packed float16 vector without allocations.
func DotF16(query []float32, vecF16 []byte) float32 {
	n := len(query)
	if len(vecF16) != n*2 || n == 0 {
		return 0
	}
	var sum float32
	i := 0
	// Unroll 4x for tighter register scheduling in Go's compiler.
	for ; i+3 < n; i += 4 {
		b := vecF16[i*2 : (i+4)*2]
		sum += query[i]*f16Table[uint16(b[0])|uint16(b[1])<<8] +
			query[i+1]*f16Table[uint16(b[2])|uint16(b[3])<<8] +
			query[i+2]*f16Table[uint16(b[4])|uint16(b[5])<<8] +
			query[i+3]*f16Table[uint16(b[6])|uint16(b[7])<<8]
	}
	for ; i < n; i++ {
		sum += query[i] * f16Table[uint16(vecF16[i*2])|uint16(vecF16[i*2+1])<<8]
	}
	return sum
}
